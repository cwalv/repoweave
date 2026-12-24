//! A wait on a child that has ended before the point it waits for fails at
//! once, naming the child's output.

#[cfg(unix)]
use crate::common::waiting::{piped_output, wait_until_ready};
#[cfg(unix)]
use std::process::Stdio;
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
#[test]
fn a_child_that_ended_first_fails_the_wait_at_once_with_its_output() {
    let mut child = crate::common::cleared_env::command("/bin/sh")
        .args(["-c", "echo it-said-this >&2; exit 3"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wait_until_ready(
            &mut child,
            Duration::from_secs(5),
            "the point",
            || false,
            piped_output,
        );
    }))
    .expect_err("the wait must fail");
    let said = failed.downcast_ref::<String>().cloned().unwrap_or_default();
    assert!(
        said.contains("ended")
            && said.contains("before the point")
            && said.contains("it-said-this"),
        "{said}"
    );
    assert!(started.elapsed() < Duration::from_secs(60));
}

#[cfg(unix)]
#[test]
fn a_child_that_reaches_the_point_returns_the_wait() {
    let mut child = crate::common::cleared_env::command("/bin/sh")
        .args(["-c", "sleep 1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_until_ready(
        &mut child,
        Duration::from_secs(60),
        "the point",
        || true,
        piped_output,
    );
    child.kill().unwrap();
    child.wait().unwrap();
}
