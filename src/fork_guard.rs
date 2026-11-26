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

/// Run `let_go` on a thread of its own while a child of this process sits
/// between its fork and its exec, held there until `let_go` is seen waiting
/// on the guard or has returned, and return what `let_go` returned.
#[cfg(all(test, unix))]
pub(crate) fn beside_a_child_between_fork_and_exec<T: Send + 'static>(
    let_go: impl FnOnce() -> T + Send + 'static,
) -> T {
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    use std::sync::atomic::Ordering;
    let (mut forked_read, forked_write) = std::io::pipe().unwrap();
    let (go_read, mut go_write) = std::io::pipe().unwrap();
    let (forked_fd, go_fd) = (forked_write.as_raw_fd(), go_read.as_raw_fd());
    let mut command = Command::new("true");
    // SAFETY: the hook calls only write and read, both async-signal-safe.
    unsafe {
        command.pre_exec(move || {
            let mut byte = [0u8; 1];
            nix::libc::write(forked_fd, b"f".as_ptr().cast(), 1);
            nix::libc::read(go_fd, byte.as_mut_ptr().cast(), 1);
            Ok(())
        });
    }
    let started = std::thread::spawn(move || spawn(&mut command).unwrap().wait().unwrap());
    let mut byte = [0u8; 1];
    forked_read.read_exact(&mut byte).unwrap();
    WAITING.store(false, Ordering::SeqCst);
    let (told, read) = std::sync::mpsc::channel();
    let letting_go = std::thread::spawn(move || told.send(let_go()).unwrap());
    let result = loop {
        if let Ok(result) = read.try_recv() {
            break result;
        }
        if WAITING.load(Ordering::SeqCst) {
            go_write.write_all(b"g").unwrap();
            break read.recv().unwrap();
        }
        std::thread::yield_now();
    };
    go_write.write_all(b"g").ok();
    letting_go.join().unwrap();
    assert!(started.join().unwrap().success());
    drop((forked_write, go_read));
    result
}

/// Whether this run is the test `name` run alone, in a fresh copy of the
/// test binary: the first call runs that copy, asserts it passed, and
/// answers false; the copy's own call answers true. A pin of what happens
/// beside a child between its fork and its exec runs alone, where no other
/// test forks a child of its own past the guard.
#[cfg(all(test, unix))]
pub(crate) fn alone(name: &str) -> bool {
    const ALONE: &str = "RWV_TEST_ALONE";
    if std::env::var_os(ALONE).is_some() {
        return true;
    }
    let mut copy = Command::new(std::env::current_exe().unwrap());
    copy.args(["--exact", name, "--test-threads=1", "--nocapture"])
        .env(ALONE, "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let out = spawn(&mut copy).unwrap().wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && said.contains("1 passed"),
        "{said}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    false
}
