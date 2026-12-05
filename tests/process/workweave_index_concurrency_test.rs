//! Two `rwv` processes creating workweaves in one project keep every index
//! entry.
//!
//! The index is mutated by reading the whole file, adding an entry, and
//! publishing the whole file back. Without the claim a losing writer's entry
//! is gone, its `rwv workweave create` still exits zero, and the workweave it
//! made is on disk but unlisted: `workweave list` and `workweave delete`
//! cannot name it.
//!
//! **Processes, not threads.** An in-process mutex satisfies a threaded drive
//! while leaving the reachable topology — two `rwv` invocations against one
//! project — exactly as lossy as before, so a threaded drive cannot tell the
//! two apart. Both drives here spawn real processes.
//!
//! **Exclusion is pinned by holding the claim, not by racing for it.** The
//! index's exclusion is a claim file created exclusively and locked by its
//! holder. A recorder that meets it held waits for as long as its lock is
//! held, and where nothing shows its holder running, no lock to read, waits
//! out the claim budget and refuses with `state-claim-held`. The recorder
//! drive holds that file itself, so while it holds the claim a recorder that
//! honors the exclusion has exactly one possible outcome, waiting at the
//! claim, and one that does not writes the index. Neither outcome depends on
//! how the scheduler interleaves the children, because the holder is the
//! test, and lets go only once every child is seen waiting.
//!
//! **Convergence is the other half.** With no claim held, N concurrent
//! recorders all succeed and all N entries are kept. That holds under every
//! interleaving for a correct index; the exclusion pin carries the proof that
//! it is the claim, not luck, that makes it hold.
//!
//! The halves are complementary, each reddened by what the other cannot see.
//! Renaming the claim file (every recorder still excludes the others) reddens
//! the exclusion pins alone; an index read that returns nothing reddens both
//! convergence drives and not the exclusion pins.
//!
//! The `rwv workweave create` drive below runs the reachable topology end to
//! end and asserts the same property of its outcome: every workweave it made
//! is listed.

use crate::common;

use repoweave::manifest::{ProjectName, WorkweaveName};
use repoweave::path_spelling::CanonicalPath;
use repoweave::workweave_index::record_workweave;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Recorders in the primitive drive.
const N: usize = 8;

/// Longer than the ten-second claim budget a waiter falls back on where
/// nothing shows its holder running.
const PAST_THE_CLAIM_BUDGET: std::time::Duration = std::time::Duration::from_secs(12);

const CHILD_ROOT: &str = "RWV_INDEX_TEST_ROOT";
const CHILD_STORE: &str = "RWV_INDEX_TEST_STORE";
const CHILD_NAME: &str = "RWV_INDEX_TEST_NAME";
const CHILD_RESULTS: &str = "RWV_INDEX_TEST_RESULTS";

const PROJECT: &str = "web-app";
const MEMBER: &str = "github/acme/lib";

/// The index's claim file. Not exported by the crate, so the literal is spelled
/// here; a wrong spelling holds nothing, the recorders succeed, and the
/// exclusion pin goes red.
const INDEX_CLAIM_FILE: &str = "rwv-workweave-index.lock";
const INDEX_FILE: &str = "rwv-workweave-index";

/// Not a test: the child half of the recorder drive. Inert in an ordinary suite
/// run — without [`CHILD_ROOT`] set it returns immediately. It records one
/// workweave and writes `ok`, or `refused <kind token>` when the record
/// refuses.
#[test]
fn recorder_child() {
    let Ok(root) = std::env::var(CHILD_ROOT) else {
        return;
    };
    let store = std::env::var(CHILD_STORE).expect("a child is given a store");
    let name = std::env::var(CHILD_NAME).expect("a child is given a name");
    let results = std::env::var(CHILD_RESULTS).expect("a child records its result");

    let project = ProjectName::new(PROJECT).expect("project name");
    let outcome = match record_workweave(
        Path::new(&root),
        &project,
        &WorkweaveName::new(&name).expect("ww name"),
        CanonicalPath::of(Path::new(&store)),
        CanonicalPath::of(Path::new(&root)),
    ) {
        Ok(()) => "ok".to_string(),
        Err(e) => match repoweave::refusal::kind_of(&e) {
            Some(kind) => format!("refused {}", kind.token()),
            None => format!("failed {e:#}"),
        },
    };
    std::fs::write(Path::new(&results).join(&name), outcome)
        .expect("result record must be writable");
}

fn recorder(root: &Path, store: &Path, results: &Path, name: &str) -> Command {
    let mut cmd =
        crate::common::cleared_env::command(std::env::current_exe().expect("test binary path"));
    cmd.args(common::test_name(recorder_child).selector());
    cmd.env(CHILD_ROOT, root);
    cmd.env(CHILD_STORE, store);
    cmd.env(CHILD_RESULTS, results);
    cmd.env(CHILD_NAME, name);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd
}

fn transcript(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn seat(i: usize) -> String {
    format!("seat{i}")
}

/// A primary root with `projects/<PROJECT>/` holding a current-shape index,
/// plus a directory the recorded workweaves point at.
fn seeded_primary(tmp: &Path, tag: &str) -> (PathBuf, PathBuf) {
    let root = tmp.join(tag);
    let project_dir = root.join("projects").join(PROJECT);
    std::fs::create_dir_all(&project_dir).expect("project dir");
    common::git_in(&project_dir, &["init", "-q"]);
    std::fs::write(
        common::index_file_of(&project_dir),
        format!(
            r#"{{"basedir":{:?},"workweaves":{{}}}}"#,
            root.join(".workweaves").to_string_lossy()
        ),
    )
    .expect("seed index");
    let store = root.join("store");
    std::fs::create_dir_all(&store).expect("store dir");
    (root, store)
}

fn recorded_workweaves(root: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(common::index_file_of(root.join("projects").join(PROJECT)))
        .expect("index readable");
    let value: serde_json::Value = serde_json::from_str(&text).expect("index parses");
    value["workweaves"]
        .as_object()
        .expect("an index has a workweaves map")
        .keys()
        .cloned()
        .collect()
}

/// Spawn every recorder at once, each with `env` set; `while_running` sees the
/// children and where each traces the pause points it passes, before the
/// drive waits for all of them to exit. The result each recorded, in seat
/// order.
fn run_recorders_with(
    root: &Path,
    store: &Path,
    results: &Path,
    env: &[(&str, &str)],
    while_running: impl FnOnce(&mut [std::process::Child], &[PathBuf]),
) -> Vec<String> {
    let traces: Vec<PathBuf> = (0..N)
        .map(|i| results.join(format!("{}.trace", seat(i))))
        .collect();
    let mut children: Vec<_> = (0..N)
        .map(|i| {
            let mut cmd = recorder(root, store, results, &seat(i));
            cmd.env(common::pause::TRACE_VARIABLE, &traces[i]);
            for (key, value) in env {
                cmd.env(key, value);
            }
            cmd.spawn().expect("concurrent recorder spawns")
        })
        .collect();
    while_running(&mut children, &traces);
    for (i, child) in children.into_iter().enumerate() {
        let out = child.wait_with_output().expect("concurrent recorder exits");
        assert!(
            out.status.success(),
            "recorder {i} crashed: {}\n{}",
            out.status,
            transcript(&out)
        );
    }
    (0..N)
        .map(|i| {
            std::fs::read_to_string(results.join(seat(i)))
                .unwrap_or_else(|e| panic!("recorder {i} recorded no result: {e}"))
        })
        .collect()
}

fn run_recorders(root: &Path, store: &Path, results: &Path) -> Vec<String> {
    run_recorders_with(root, store, results, &[], |_, _| {})
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test acting as the process that holds the lock another rwv meets"
)]
#[test]
fn a_held_claim_keeps_every_recorder_waiting_past_the_budget_until_it_is_let_go() {
    let tmp = common::tempdir().expect("tempdir");
    let (root, store) = seeded_primary(tmp.path(), "held");
    let results = tmp.path().join("results");
    std::fs::create_dir_all(&results).expect("results dir");
    let store_dir = root.join("projects").join(PROJECT).join(".git");
    let before = std::fs::read(store_dir.join(INDEX_FILE)).expect("seeded index");

    let claim = store_dir.join(INDEX_CLAIM_FILE);
    let holder = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&claim)
        .expect("the test takes the claim itself");
    holder.try_lock().expect("the test holds the claim's lock");
    let mut holder = Some(holder);
    let outcomes = run_recorders_with(&root, &store, &results, &[], |children, traces| {
        if let Err(i) = common::pause::until_each_passes(children, traces, "claim-held") {
            panic!("recorder {i} ended without waiting at the held claim");
        }
        std::thread::sleep(PAST_THE_CLAIM_BUDGET);
        assert_eq!(
            std::fs::read(store_dir.join(INDEX_FILE)).expect("index still present"),
            before,
            "a recorder wrote the index while a peer held the claim"
        );
        std::fs::remove_file(&claim).expect("the test releases the claim");
        drop(holder.take());
    });
    assert_eq!(outcomes, vec!["ok".to_string(); N]);
    assert_eq!(recorded_workweaves(&root).len(), N);
}

/// Where the filesystem has no advisory locks, a claim names its holder and
/// nothing shows whether it runs, so a recorder waits out the claim budget and
/// refuses. The holder named is on another host, which no check here can show
/// gone.
#[test]
fn without_locks_a_held_claim_refuses_every_recorder_and_leaves_the_index_untouched() {
    let tmp = common::tempdir().expect("tempdir");
    let (root, store) = seeded_primary(tmp.path(), "held-no-locks");
    let results = tmp.path().join("results");
    std::fs::create_dir_all(&results).expect("results dir");
    let store_dir = root.join("projects").join(PROJECT).join(".git");
    let before = std::fs::read(store_dir.join(INDEX_FILE)).expect("seeded index");

    let claim = store_dir.join(INDEX_CLAIM_FILE);
    std::fs::write(&claim, "pid 1 host another-host\n").expect("the test takes the claim itself");
    let outcomes = run_recorders_with(
        &root,
        &store,
        &results,
        &[("RWV_TEST_WITHHOLD", "advisory-lock")],
        |_, _| {},
    );
    let refused = format!(
        "refused {}",
        repoweave::refusal::RefusalKind::StateClaimHeld.token()
    );
    assert_eq!(
        outcomes,
        vec![refused; N],
        "while a peer holds the claim every recorder must refuse; one that \
         succeeded wrote without the exclusion"
    );
    assert_eq!(
        std::fs::read(store_dir.join(INDEX_FILE)).expect("index still present"),
        before,
        "a refused record must write nothing"
    );
    std::fs::remove_file(&claim).expect("the test releases the claim");
}

#[test]
fn concurrent_recorders_keep_every_entry() {
    let tmp = common::tempdir().expect("tempdir");
    let (root, store) = seeded_primary(tmp.path(), "concurrent");
    let results = tmp.path().join("results");
    std::fs::create_dir_all(&results).expect("results dir");
    let outcomes = run_recorders(&root, &store, &results);
    assert_eq!(outcomes, vec!["ok".to_string(); N]);
    let kept = recorded_workweaves(&root);
    assert_eq!(
        kept.len(),
        N,
        "every concurrent entry must survive: a whole-file publish that lost \
         one returns Ok, and the workweave it named is then unlisted. \
         Kept {kept:?}"
    );
}

fn rwv_at(bin: &Path, root: &Path, args: &[&str]) -> Command {
    let mut cmd = crate::common::cleared_env::command(bin);
    cmd.args(args);
    cmd.current_dir(root);
    // rwv shells out to git; a polluted GIT_* env would point those
    // subprocesses at the wrong repo, and the default-branch pin mirrors
    // `common::rwv`.
    cmd.env("GIT_CONFIG_COUNT", "1");
    cmd.env("GIT_CONFIG_KEY_0", "init.defaultBranch");
    cmd.env("GIT_CONFIG_VALUE_0", "main");
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_COMMON_DIR",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        cmd.env_remove(var);
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd
}

/// The production drive: `rwv workweave create` twice at once, in one project.
///
/// This is the reachable topology. `create` reaches no op-state check, so
/// nothing anywhere refuses to let the two overlap, and each one records its
/// workweave into the one shared index.
#[test]
fn two_concurrent_creates_list_both_workweaves() {
    let bin = common::rwv_binary();

    // Control: the same two creates, one after the other.
    let serial_ws = common::build_workspace(PROJECT, &[(MEMBER, "owned")]);
    for name in ["alpha", "beta"] {
        let out = rwv_at(
            &bin,
            &serial_ws.workspace,
            &["workweave", "create", "--project", PROJECT, name],
        )
        .output()
        .expect("serial create spawns");
        assert!(
            out.status.success(),
            "serial create {name} failed: {}\n{}",
            out.status,
            transcript(&out)
        );
    }
    assert_eq!(
        recorded_workweaves(&serial_ws.workspace),
        vec!["alpha".to_string(), "beta".to_string()],
        "the serial drive must list both; if it does not, the concurrent \
         result below is not about concurrency"
    );

    // Drive: both creates in flight together.
    let ws = common::build_workspace(PROJECT, &[(MEMBER, "owned")]);
    let children: Vec<_> = ["alpha", "beta"]
        .iter()
        .map(|name| {
            (
                *name,
                rwv_at(
                    &bin,
                    &ws.workspace,
                    &["workweave", "create", "--project", PROJECT, name],
                )
                .spawn()
                .expect("concurrent create spawns"),
            )
        })
        .collect();
    for (name, child) in children {
        let out = child.wait_with_output().expect("concurrent create exits");
        assert!(
            out.status.success(),
            "concurrent create {name} failed: {}\n{}",
            out.status,
            transcript(&out)
        );
    }

    assert_eq!(
        recorded_workweaves(&ws.workspace),
        vec!["alpha".to_string(), "beta".to_string()],
        "a workweave the index lost is on disk but unlisted: `workweave list` \
         and `workweave delete` cannot name it. Both creates exited zero"
    );
}
