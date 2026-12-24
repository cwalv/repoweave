//! The stranded-commit invariant reads an operation's records as rwv's
//! bookkeeping: a record commit itself is never a version, and a commit only a
//! record reaches is reached by nothing. Of what only jj's keep refs
//! reach, what jj makes for itself is no version, and any other commit is. The
//! operation log's own commits are none either, and what only it holds is
//! neither lost nor kept as a branch keeps it.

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

const LOG: &str = "refs/rwv/log/1-a";

/// A commit on `HEAD` that adds `path`.
fn work(sandbox: &Sandbox, dir: &std::path::Path, path: &str, message: &str) -> String {
    let blob = sandbox.git_with_stdin(dir, &["hash-object", "-w", "--stdin"], path.as_bytes());
    let mut listing = sandbox.git_ok(dir, &["ls-tree", "HEAD"]);
    listing.push_str(&format!("100644 blob {}\t{path}\n", blob.trim()));
    let tree = sandbox.git_with_stdin(dir, &["mktree"], listing.as_bytes());
    let made = ["commit-tree", tree.trim(), "-p", "HEAD", "-m", message];
    sandbox.git_ok(dir, &made).trim().to_owned()
}

/// The entry's ref, moved to a commit of its own on `holds`.
fn log_holds(sandbox: &Sandbox, dir: &std::path::Path, holds: &[&str], round: &str) {
    let tree = sandbox.git_with_stdin(dir, &["mktree"], b"");
    let mut args = vec!["commit-tree", tree.trim(), "-m", round];
    args.extend(holds.iter().flat_map(|commit| ["-p", commit]));
    let own = sandbox.git_ok(dir, &args);
    sandbox.git_ok(dir, &["update-ref", LOG, own.trim()]);
}

/// The commits the step from what stands to what `step` leaves strands.
fn stranded_by(sandbox: &Sandbox, step: impl FnOnce()) -> Vec<String> {
    let before = snapshot(sandbox);
    step();
    let found = stranded(sandbox, &before, &snapshot(sandbox), &[]);
    let commit = |v| match v {
        Violation::Stranded { commit, .. } => commit,
        other => panic!("{other}"),
    };
    found.into_iter().map(commit).collect()
}

#[test]
fn an_entry_of_the_log_that_goes_on_strands_nothing() {
    let sandbox = Sandbox::new(Seed::default());
    let dir = origin(&sandbox);
    log_holds(&sandbox, &dir, &["HEAD"], "one round");
    let on = || log_holds(&sandbox, &dir, &["HEAD"], "two rounds");
    assert_eq!(stranded_by(&sandbox, on), Vec::<String>::new());
}

#[test]
fn a_commit_a_branch_held_and_only_the_log_holds_now_is_stranded() {
    let sandbox = Sandbox::new(Seed::default());
    let dir = origin(&sandbox);
    for held_at in ["refs/heads/side", "refs/rwv/backup/side/held"] {
        let side = work(&sandbox, &dir, "side.txt", "side");
        sandbox.git_ok(&dir, &["update-ref", held_at, &side]);
        let gone = || {
            log_holds(&sandbox, &dir, &[&side], "one round");
            sandbox.git_ok(&dir, &["update-ref", "-d", held_at]);
        };
        assert_eq!(
            stranded_by(&sandbox, gone),
            std::slice::from_ref(&side),
            "{held_at}"
        );
        sandbox.git_ok(&dir, &["update-ref", "-d", LOG]);
    }
}

/// Told by the ref and not by the subject, which anyone may write.
#[test]
fn a_commit_only_the_log_held_and_nothing_holds_now_is_stranded() {
    let sandbox = Sandbox::new(Seed::default());
    let dir = origin(&sandbox);
    let side = work(&sandbox, &dir, "side.txt", "rwv log entry 1-a");
    let other = work(&sandbox, &dir, "other.txt", "other");
    log_holds(&sandbox, &dir, &[&side, &other], "one round");
    let still = || log_holds(&sandbox, &dir, &[&side, &other], "two rounds");
    assert_eq!(stranded_by(&sandbox, still), Vec::<String>::new());
    let gone = || log_holds(&sandbox, &dir, &[&other], "three rounds");
    assert_eq!(stranded_by(&sandbox, gone), [side]);
}
