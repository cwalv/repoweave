//! A test's `HOME`, for both suites: `tests/common/cleared_env.rs` for the
//! integration suite, and `src/test_env.rs` for unit tests, whose library
//! includes this file by path.
//!
//! A thread's destructor does not remove every home: `std::thread::scope`
//! returns once its closures have, so the process can exit before its threads'
//! destructors run. What they leave, `atexit` removes.

use std::collections::BTreeSet;
use std::ffi::c_int;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, Once, PoisonError};
use std::time::Duration;

/// `None` once the process is exiting. A home is removed only under this lock,
/// so exit cannot cut a removal short.
static HELD: Mutex<Option<BTreeSet<PathBuf>>> = Mutex::new(Some(BTreeSet::new()));

fn held() -> MutexGuard<'static, Option<BTreeSet<PathBuf>>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

extern "C" {
    fn atexit(callback: extern "C" fn()) -> c_int;
}

extern "C" fn remove_held_homes() {
    let mut held = held();
    for home in held.take().into_iter().flatten() {
        remove(&home);
    }
}

/// On Windows a virus scanner or an indexer opens files just written, and a
/// file held open, or its directory, is not removed until it is let go.
fn remove(home: &Path) {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    const DIR_NOT_EMPTY: i32 = 145;
    let is_held = |e: &Error| {
        let held = [ACCESS_DENIED, SHARING_VIOLATION, DIR_NOT_EMPTY].map(Some);
        cfg!(windows) && held.contains(&e.raw_os_error())
    };
    let mut removed = std::fs::remove_dir_all(home);
    for _ in 0..20 {
        if !removed.as_ref().is_err_and(is_held) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
        removed = std::fs::remove_dir_all(home);
    }
    if let Err(e) = removed {
        if e.kind() != ErrorKind::NotFound {
            eprintln!("the test home {} stays: {e}", home.display());
        }
    }
}

/// No fsyncs, and none of the maintenance git starts in the background, which
/// writes to a repository after the command that a test waited for.
pub(crate) const QUIET_GIT: &str =
    "[core]\n\tfsync = none\n[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n";

pub(crate) struct TestHome(PathBuf);

impl TestHome {
    /// A new directory under `homes_dir` whose global git config holds
    /// `identity` and [`QUIET_GIT`], nothing else.
    pub(crate) fn create(homes_dir: &Path, identity: (&str, &str)) -> Self {
        static AT_EXIT: Once = Once::new();
        static NEXT: AtomicU64 = AtomicU64::new(0);
        AT_EXIT.call_once(|| {
            // SAFETY: the callback is a plain function that does not unwind.
            let refused = unsafe { atexit(remove_held_homes) };
            assert_eq!(refused, 0, "atexit refused the test homes' removal");
        });
        let home = homes_dir.join(format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        held()
            .as_mut()
            .expect("no test home is made once the process is exiting")
            .insert(home.clone());
        std::fs::create_dir_all(&home).expect("create a test home");
        std::fs::write(
            home.join(".gitconfig"),
            format!(
                "[user]\n\tname = {}\n\temail = {}\n{QUIET_GIT}",
                identity.0, identity.1
            ),
        )
        .expect("write the test home's git config");
        TestHome(home)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        let mut held = held();
        if held.as_mut().is_some_and(|homes| homes.remove(&self.0)) {
            remove(&self.0);
        }
    }
}
