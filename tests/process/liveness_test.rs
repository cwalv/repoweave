//! Whether a process that holds a file while it runs reads as running to
//! another process: held through a lock file beside a state file that is
//! replaced meanwhile, with the pid the refusal names, and on a filesystem
//! with no advisory locks by the pid its file names.
//!
//! Processes, not threads: a lock is on a process's open file, and the
//! kernel drops it when the process dies, however it dies.
#![cfg(all(unix, feature = "test-pause"))]

use crate::common;

use repoweave::{beside, Running, Runs, Who};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};

const CHILD_STATE: &str = "RWV_LIVENESS_TEST_STATE";
const CHILD_ROLE: &str = "RWV_LIVENESS_TEST_ROLE";
const CHILD_READY: &str = "RWV_LIVENESS_TEST_READY";
const CHILD_DAEMON: &str = "RWV_LIVENESS_TEST_DAEMON";

/// Not a test: the child half of the drive, inert without [`CHILD_ROLE`].
///
/// A holder holds the lock file beside its state file, says it is ready,
/// optionally starts a process it leaves running, and holds until its stdin
/// closes. An asker prints what it reads of the state file's holder.
#[test]
fn liveness_child() {
    let Ok(role) = std::env::var(CHILD_ROLE) else {
        return;
    };
    let state = PathBuf::from(std::env::var(CHILD_STATE).expect("a child is given a state file"));
    match role.as_str() {
        "hold" => {
            let _held = Running::hold_beside(&state).expect("the holder holds its file");
            if let Ok(daemon) = std::env::var(CHILD_DAEMON) {
                #[expect(
                    clippy::zombie_processes,
                    reason = "left running on purpose: a process the holder leaves behind holds no lock"
                )]
                let left = common::cleared_env::command("sleep")
                    .arg("600")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("the holder starts a process it leaves behind");
                std::fs::write(daemon, left.id().to_string()).expect("the daemon's pid is kept");
            }
            let ready = std::env::var(CHILD_READY).expect("a holder is given a marker");
            std::fs::write(ready, b"").expect("the holder says it is ready");
            let mut sink = Vec::new();
            let _ = std::io::stdin().read_to_end(&mut sink);
        }
        "ask" => println!("\nANSWER {:?}", Running::asks_beside(&state)),
        other => panic!("no role {other}"),
    }
}

struct Holder {
    child: Child,
    daemon: Option<u32>,
}

fn hold(tmp: &Path, state: &Path, leaves_a_daemon: bool, withheld: bool) -> Holder {
    let ready = tmp.join("ready");
    let daemon = tmp.join("daemon");
    let mut cmd = child_command(state, "hold", withheld);
    cmd.env(CHILD_READY, &ready)
        .stdin(Stdio::piped())
        .stdout(Stdio::null());
    if leaves_a_daemon {
        cmd.env(CHILD_DAEMON, &daemon);
    }
    let mut child = cmd.spawn().expect("a holder spawns");
    while !ready.exists() {
        if let Some(status) = child.try_wait().expect("a holder's status") {
            panic!("the holder ended ({status}) before it held");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let daemon = leaves_a_daemon.then(|| {
        std::fs::read_to_string(&daemon)
            .expect("the daemon's pid")
            .parse()
            .expect("a pid")
    });
    Holder { child, daemon }
}

fn child_command(state: &Path, role: &str, withheld: bool) -> std::process::Command {
    let mut cmd = common::cleared_env::command(std::env::current_exe().expect("test binary path"));
    cmd.args(common::test_name(liveness_child).selector())
        .arg("--nocapture")
        .env(CHILD_ROLE, role)
        .env(CHILD_STATE, state);
    if withheld {
        cmd.env("RWV_TEST_WITHHOLD", "advisory-lock");
    }
    cmd
}

fn ask_in_child(state: &Path, withheld: bool) -> String {
    let out = child_command(state, "ask", withheld)
        .output()
        .expect("an asker runs");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("ANSWER "))
        .unwrap_or_else(|| panic!("the asker printed no answer:\n{out:?}"))
        .to_owned()
}

fn end(mut holder: Holder) {
    holder.child.kill().expect("a holder is killed");
    holder.child.wait().expect("a holder is waited on");
    if let Some(daemon) = holder.daemon {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(daemon as i32),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
}

fn named_pid(runs: Runs) -> u32 {
    match runs {
        Runs::Yes(Some(Who { pid, .. })) => pid,
        other => panic!("expected a running holder with its pid, read {other:?}"),
    }
}

fn state_in(tmp: &Path) -> PathBuf {
    let state = tmp.join("state");
    std::fs::write(&state, b"1").expect("a state file");
    state
}

#[test]
fn a_live_holder_reads_as_running_with_its_pid_and_a_killed_one_does_not() {
    let tmp = common::tempdir().unwrap();
    let state = state_in(tmp.path());
    assert_eq!(
        Running::asks_beside(&state),
        Runs::No,
        "nothing holds it yet"
    );
    let holder = hold(tmp.path(), &state, false, false);
    assert_eq!(named_pid(Running::asks_beside(&state)), holder.child.id());
    let mut holder = holder;
    holder.child.kill().unwrap();
    holder.child.wait().unwrap();
    assert_eq!(Running::asks_beside(&state), Runs::No);
}

#[test]
fn a_holder_whose_state_file_was_replaced_meanwhile_still_reads_as_running() {
    let tmp = common::tempdir().unwrap();
    let state = state_in(tmp.path());
    let holder = hold(tmp.path(), &state, false, false);
    for generation in 2..5 {
        let next = tmp.path().join("state.next");
        std::fs::write(&next, generation.to_string()).unwrap();
        std::fs::rename(&next, &state).unwrap();
        assert_eq!(named_pid(Running::asks_beside(&state)), holder.child.id());
    }
    end(holder);
}

#[test]
fn a_process_the_holder_left_behind_does_not_keep_it_running() {
    let tmp = common::tempdir().unwrap();
    let state = state_in(tmp.path());
    let mut holder = hold(tmp.path(), &state, true, false);
    let daemon = nix::unistd::Pid::from_raw(holder.daemon.unwrap() as i32);
    assert_eq!(named_pid(Running::asks_beside(&state)), holder.child.id());
    holder.child.kill().unwrap();
    holder.child.wait().unwrap();
    assert!(
        nix::sys::signal::kill(daemon, None).is_ok(),
        "the process the holder left behind still runs"
    );
    assert_eq!(Running::asks_beside(&state), Runs::No);
    end(holder);
}

#[test]
fn without_advisory_locks_only_a_process_that_is_gone_is_told() {
    let tmp = common::tempdir().unwrap();
    let state = state_in(tmp.path());
    let holder = hold(tmp.path(), &state, false, true);
    let pid = holder.child.id();
    assert_eq!(
        ask_in_child(&state, true),
        format!(
            "{:?}",
            Runs::Unknown(Some(Who {
                pid,
                host: host_of(&state)
            }))
        )
    );
    let mut holder = holder;
    holder.child.kill().unwrap();
    holder.child.wait().unwrap();
    assert_eq!(ask_in_child(&state, true), "No");
}

fn host_of(state: &Path) -> String {
    std::fs::read_to_string(beside(state))
        .unwrap()
        .split_whitespace()
        .nth(3)
        .unwrap()
        .to_owned()
}

#[test]
fn without_advisory_locks_a_holder_that_cannot_be_shown_gone_is_never_read_as_gone() {
    let tmp = common::tempdir().unwrap();
    let state = state_in(tmp.path());
    let dead = {
        let mut child = common::cleared_env::command("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        pid
    };
    let other_host = format!("pid {dead} host another-host.invalid\n");
    std::fs::write(beside(&state), other_host).unwrap();
    assert!(
        ask_in_child(&state, true).starts_with("Unknown(Some("),
        "a holder on another host is named, and nothing says that it runs"
    );
    std::fs::write(beside(&state), "not a holder's file\n").unwrap();
    assert_eq!(ask_in_child(&state, true), "Unknown(None)");
}

#[cfg(unix)]
#[test]
fn a_hook_ends_what_runs_the_program_it_names_and_nothing_else() {
    use std::os::unix::process::ExitStatusExt;
    for (program, is_ended) in [("git*", false), ("sleep", true)] {
        let mut other = common::cleared_env::command("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let script = common::ends_its_own::ends_its_own(&other.id().to_string(), program);
        let hook = common::cleared_env::command("sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&hook.stderr).into_owned();
        assert_eq!(said.contains("not killed"), !is_ended, "{said}");
        if !is_ended {
            assert_eq!(other.try_wait().unwrap(), None);
            other.kill().unwrap();
        }
        assert_eq!(other.wait().unwrap().signal(), Some(9));
    }
}
