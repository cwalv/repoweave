//! The stranded-commit invariant reads an operation's records as rwv's
//! bookkeeping: a record commit itself is never a version, and a commit only a
//! record reaches is reached by nothing. Of what only jj's keep refs
//! reach, what jj makes for itself is no version, and any other commit is.

use crate::common;

use common::scenario_invariants::{snapshot, stranded, Violation};
use common::scenario_sandbox::{RemoteKind, Repo, Sandbox, Seed, Store};

const RECORD: &str = "refs/rwv/records/1/0";

fn origin(sandbox: &Sandbox) -> std::path::PathBuf {
    sandbox.store_dir(Repo::Proj, Store::Remote(RemoteKind::Origin))
}

/// A record commit, its tree holding the outcome alone, its parent `holds`,
/// filed at [`RECORD`].
fn file_record(sandbox: &Sandbox, dir: &std::path::Path, holds: &str) -> String {
    let blob = sandbox.git_with_stdin(dir, &["hash-object", "-w", "--stdin"], b"outcome\n");
    let tree = sandbox.git_with_stdin(
        dir,
        &["mktree"],
        format!("100644 blob {}\toutcome\n", blob.trim()).as_bytes(),
    );
    let record = sandbox.git_ok(
        dir,
        &["commit-tree", tree.trim(), "-p", holds, "-m", "record"],
    );
    sandbox.git_ok(dir, &["update-ref", RECORD, record.trim()]);
    record.trim().to_owned()
}

#[test]
fn a_record_released_strands_nothing() {
    let sandbox = Sandbox::new(Seed::default());
    let dir = origin(&sandbox);
    let head = sandbox.git_ok(&dir, &["rev-parse", "HEAD"]);
    file_record(&sandbox, &dir, head.trim());
    let before = snapshot(&sandbox);
    sandbox.git_ok(&dir, &["update-ref", "-d", RECORD]);
    let after = snapshot(&sandbox);

    assert_eq!(stranded(&sandbox, &before, &after, &[]), Vec::new());
}

#[test]
fn a_commit_left_reached_only_by_a_record_is_stranded() {
    let sandbox = Sandbox::new(Seed::default());
    let dir = origin(&sandbox);
    let blob = sandbox.git_with_stdin(&dir, &["hash-object", "-w", "--stdin"], b"only on side\n");
    let mut listing = sandbox.git_ok(&dir, &["ls-tree", "HEAD"]);
    listing.push_str(&format!("100644 blob {}\tside.txt\n", blob.trim()));
    let tree = sandbox.git_with_stdin(&dir, &["mktree"], listing.as_bytes());
    let side = sandbox
        .git_ok(
            &dir,
            &["commit-tree", tree.trim(), "-p", "HEAD", "-m", "side"],
        )
        .trim()
        .to_owned();
    sandbox.git_ok(&dir, &["update-ref", "refs/heads/side", &side]);
    file_record(&sandbox, &dir, &side);
    let before = snapshot(&sandbox);
    sandbox.git_ok(&dir, &["update-ref", "-d", "refs/heads/side"]);
    let after = snapshot(&sandbox);

    assert!(
        stranded(&sandbox, &before, &after, &[])
            .iter()
            .any(|v| matches!(v, Violation::Stranded { commit, .. } if *commit == side)),
        "a commit only a record reaches must read as stranded"
    );
}

/// Drops a keep ref of a commit on `HEAD` with `tree` and `message`; whether
/// that strands it.
fn dropping_a_keep_ref_strands(tree: &str, message: &str) -> bool {
    let sandbox = Sandbox::new(Seed::default());
    let dir = origin(&sandbox);
    let blob = sandbox.git_with_stdin(&dir, &["hash-object", "-w", "--stdin"], b"work\n");
    let mut listing = sandbox.git_ok(&dir, &["ls-tree", "HEAD"]);
    listing.push_str(&format!("100644 blob {}\twork.txt\n", blob.trim()));
    let with_work = sandbox.git_with_stdin(&dir, &["mktree"], listing.as_bytes());
    let tree = match tree {
        "with work" => with_work.trim().to_owned(),
        same => same.to_owned(),
    };
    let made = sandbox.git_with_stdin(
        &dir,
        &["commit-tree", &tree, "-p", "HEAD"],
        message.as_bytes(),
    );
    let keep = format!("refs/jj/keep/{}", made.trim());
    sandbox.git_ok(&dir, &["update-ref", &keep, made.trim()]);
    let before = snapshot(&sandbox);
    sandbox.git_ok(&dir, &["update-ref", "-d", &keep]);
    let after = snapshot(&sandbox);
    !stranded(&sandbox, &before, &after, &[]).is_empty()
}

#[test]
fn a_commit_jj_keeps_is_stranded_unless_jj_made_it_for_itself() {
    assert!(!dropping_a_keep_ref_strands("HEAD^{tree}", ""));
    assert!(dropping_a_keep_ref_strands("with work", ""));
    assert!(dropping_a_keep_ref_strands("with work", "work"));
}
