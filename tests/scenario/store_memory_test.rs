//! What a snapshot remembers of a store holds only while nothing it was read
//! from has changed: not a ref, not an object it needed, and not between the
//! reading of its key and the asking.

use crate::common;

use common::scenario_content::contents;
use common::scenario_invariants::snapshot;
use common::scenario_sandbox::{Machine, Place, RemoteKind, Repo, Sandbox, Seed, Store};
use common::store_memory;

fn origin(sandbox: &Sandbox) -> std::path::PathBuf {
    sandbox.store_dir(Repo::Proj, Store::Remote(RemoteKind::Origin))
}

fn branch_with_a_loose_commit(sandbox: &Sandbox, dir: &std::path::Path) -> String {
    let tree = sandbox.git_ok(dir, &["rev-parse", "HEAD^{tree}"]);
    let commit = sandbox.git_ok(
        dir,
        &["commit-tree", tree.trim(), "-p", "HEAD", "-m", "needed"],
    );
    sandbox.git_ok(dir, &["update-ref", "refs/heads/needed", commit.trim()]);
    commit.trim().to_owned()
}

#[test]
fn a_step_that_loses_an_object_a_ref_needs_is_asked_again_and_fails() {
    let sandbox = Sandbox::new(Seed::default());
    let dir = origin(&sandbox);
    let commit = branch_with_a_loose_commit(&sandbox, &dir);
    snapshot(&sandbox);
    let loose = dir.join("objects").join(&commit[..2]).join(&commit[2..]);
    std::fs::remove_file(&loose).unwrap();

    let taken = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| snapshot(&sandbox)));

    let panic = taken.expect_err("the lost commit must fail the snapshot");
    let said = panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|said| (*said).to_owned()))
        .unwrap_or_default();
    assert!(
        said.contains("rev-list") && said.contains("failed"),
        "git's own failure, not the memory's: {said}"
    );
}

#[test]
fn a_new_object_and_no_ref_moved_is_answered_from_memory() {
    let sandbox = Sandbox::new(Seed::default());
    let dir = origin(&sandbox);
    branch_with_a_loose_commit(&sandbox, &dir);
    snapshot(&sandbox);
    sandbox.git_with_stdin(&dir, &["hash-object", "-w", "--stdin"], b"new\n");
    let asked = store_memory::asked();
    let remembered = store_memory::answered_from_memory();

    snapshot(&sandbox);

    assert_eq!(store_memory::asked(), asked);
    assert!(store_memory::answered_from_memory() > remembered);
}

#[test]
fn an_answer_asked_while_the_store_changed_is_not_remembered() {
    let sandbox = Sandbox::new(Seed::default());
    let dir = origin(&sandbox);
    let ask = |write: bool| {
        if write {
            sandbox.git_ok(&dir, &["update-ref", "refs/heads/during", "HEAD"]);
        }
    };
    let asked = store_memory::asked();

    store_memory::of_store(&dir, b"", || ask(true));
    store_memory::of_store(&dir, b"", || ask(false));
    store_memory::of_store(&dir, b"", || ask(false));

    assert_eq!(store_memory::asked() - asked, 2);
}

#[test]
fn a_log_ref_moved_and_no_branch_moved_is_asked_again() {
    let sandbox = Sandbox::new(Seed::default());
    let dir = origin(&sandbox);
    let first = branch_with_a_loose_commit(&sandbox, &dir);
    sandbox.git_ok(&dir, &["update-ref", "refs/rwv/log/entry", &first]);
    snapshot(&sandbox);
    let head = sandbox.git_ok(&dir, &["rev-parse", "HEAD"]);
    sandbox.git_ok(&dir, &["update-ref", "refs/rwv/log/entry", head.trim()]);
    let asked = store_memory::asked();

    snapshot(&sandbox);

    assert!(store_memory::asked() > asked);
}

#[test]
fn a_packed_ref_edited_with_no_loose_ref_moved_is_asked_again() {
    let sandbox = Sandbox::new(Seed::default());
    let dir = origin(&sandbox);
    let needed = branch_with_a_loose_commit(&sandbox, &dir);
    sandbox.git_ok(&dir, &["pack-refs", "--all", "--prune"]);
    snapshot(&sandbox);
    let head = sandbox.git_ok(&dir, &["rev-parse", "HEAD"]);
    let packed = std::fs::read_to_string(dir.join("packed-refs")).unwrap();
    std::fs::write(
        dir.join("packed-refs"),
        packed.replace(&needed, head.trim()),
    )
    .unwrap();
    let asked = store_memory::asked();

    snapshot(&sandbox);

    assert!(store_memory::asked() > asked);
}

#[test]
fn a_linked_worktrees_head_moved_with_no_ref_moved_is_asked_again() {
    let sandbox = Sandbox::new(Seed::default());
    let dir = origin(&sandbox);
    let needed = branch_with_a_loose_commit(&sandbox, &dir);
    let linked = dir.parent().unwrap().join("linked-worktree");
    sandbox.git_ok(
        &dir,
        &[
            "worktree",
            "add",
            "--detach",
            linked.to_str().unwrap(),
            "HEAD",
        ],
    );
    snapshot(&sandbox);
    let name = std::fs::read_dir(dir.join("worktrees"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::write(name.join("HEAD"), format!("{needed}\n")).unwrap();
    let asked = store_memory::asked();

    snapshot(&sandbox);

    assert!(store_memory::asked() > asked);
}

fn cloned_checkout(sandbox: &Sandbox) -> std::path::PathBuf {
    let machine = Machine::A;
    let checkout = sandbox.checkout(&Place::Primary(machine), Repo::Proj);
    std::fs::create_dir_all(sandbox.weave_root(machine).join("projects")).unwrap();
    std::fs::create_dir_all(checkout.parent().unwrap()).unwrap();
    let from = origin(sandbox);
    sandbox.git_ok(
        &sandbox.weave_root(machine),
        &[
            "clone",
            "-q",
            from.to_str().unwrap(),
            checkout.to_str().unwrap(),
        ],
    );
    checkout
}

#[test]
fn a_checkouts_index_changed_alone_is_asked_again() {
    let sandbox = Sandbox::new(Seed::default());
    let checkout = cloned_checkout(&sandbox);
    snapshot(&sandbox);
    let lock = sandbox.git_ok(&checkout, &["hash-object", "-w", "rwv.lock"]);
    let unmerged: String = (1..=3)
        .map(|stage| format!("100644 {} {stage}\trwv.lock\n", lock.trim()))
        .collect();
    sandbox.git_with_stdin(
        &checkout,
        &["update-index", "--index-info"],
        unmerged.as_bytes(),
    );
    let asked = store_memory::asked();

    snapshot(&sandbox);

    assert!(store_memory::asked() > asked);
}

#[test]
fn a_working_files_content_changed_alone_is_asked_again() {
    let sandbox = Sandbox::new(Seed::default());
    let checkout = cloned_checkout(&sandbox);
    std::fs::write(checkout.join("notes.txt"), "first\n").unwrap();
    let before = contents(&sandbox);
    std::fs::write(checkout.join("notes.txt"), "other\n").unwrap();
    let asked = store_memory::asked();

    let after = contents(&sandbox);

    assert!(store_memory::asked() > asked);
    assert_ne!(before, after);
}

#[test]
fn a_checked_out_branch_moved_with_no_index_change_is_asked_again() {
    let sandbox = Sandbox::new(Seed::default());
    let checkout = cloned_checkout(&sandbox);
    let branch = sandbox.git_ok(&checkout, &["symbolic-ref", "HEAD"]);
    let moved = branch_with_a_loose_commit(&sandbox, &checkout);
    let before = contents(&sandbox);
    sandbox.git_ok(&checkout, &["update-ref", branch.trim(), &moved]);
    let asked = store_memory::asked();

    let after = contents(&sandbox);

    assert!(store_memory::asked() > asked);
    assert_ne!(before, after);
}

#[test]
fn an_unchanged_checkout_is_answered_from_memory() {
    let sandbox = Sandbox::new(Seed::default());
    let checkout = cloned_checkout(&sandbox);
    std::fs::write(checkout.join("notes.txt"), "first\n").unwrap();
    let before = contents(&sandbox);
    let asked = store_memory::asked();
    let remembered = store_memory::answered_from_memory();

    let after = contents(&sandbox);

    assert_eq!(store_memory::asked(), asked);
    assert!(store_memory::answered_from_memory() > remembered);
    assert_eq!(before, after);
}
