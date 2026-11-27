//! The stranded-commit invariant reads an operation's records as rwv's
//! bookkeeping: a record commit itself is never a version, and a commit only a
//! record reaches is reached by nothing.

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
