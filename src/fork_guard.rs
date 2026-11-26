//! A child this process starts shares every open file of it from its fork
//! until its exec, and a lock taken on a file's open description stays taken
//! while any copy of it is open. So a hold let go while another thread's
//! child sits between its fork and its exec would stay held by that child.
//! Every child is started holding this guard shared until it has executed,
//! and a hold is let go holding it exclusively, so no child is ever between
//! its fork and its exec when a hold is let go.

use std::process::{Child, Command, ExitStatus};
use std::sync::RwLock;

static GUARD: RwLock<()> = RwLock::new(());

/// Start `command`'s child. `Command::spawn` returns once the child has
/// executed, or has failed to.
pub(crate) fn spawn(command: &mut Command) -> std::io::Result<Child> {
    let _forking = GUARD.read().unwrap_or_else(|e| e.into_inner());
    command.spawn()
}

/// Run `command` to its end, its standard streams inherited.
pub(crate) fn status(command: &mut Command) -> std::io::Result<ExitStatus> {
    spawn(command)?.wait()
}

/// Run `let_go`, which lets go of a hold, where no child of this process is
/// between its fork and its exec.
pub(crate) fn release<T>(let_go: impl FnOnce() -> T) -> T {
    #[cfg(test)]
    WAITING.store(true, std::sync::atomic::Ordering::SeqCst);
    let _alone = GUARD.write().unwrap_or_else(|e| e.into_inner());
    let_go()
}

/// Set once a release has begun waiting for the children being started.
#[cfg(test)]
pub(crate) static WAITING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
