//! Waits for a child to reach a point, and fails at once when it ended first.

use std::io::Read;
use std::process::Child;
use std::time::{Duration, Instant};

/// Returns once `ready` holds. A child that has ended first fails the test
/// there and then, with its status and `output`, instead of at `within`.
pub fn wait_until_ready(
    child: &mut Child,
    within: Duration,
    what: &str,
    mut ready: impl FnMut() -> bool,
    output: impl FnOnce(&mut Child) -> String,
) {
    let deadline = Instant::now() + within;
    while !ready() {
        if let Some(status) = child.try_wait().unwrap() {
            if ready() {
                return;
            }
            panic!(
                "the child ended ({status}) before {what}: {}",
                output(child)
            );
        }
        assert!(
            Instant::now() < deadline,
            "{what} did not happen in {}s",
            within.as_secs()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What a child spawned with piped standard output and error has written.
pub fn piped_output(child: &mut Child) -> String {
    let mut text = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut text);
    }
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut text);
    }
    text
}
