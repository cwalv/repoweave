//! Which file a test's command starts, for both suites:
//! `tests/common/cleared_env.rs`, and `src/test_env.rs`, whose library
//! includes this file by path.
//!
//! std starts a program with `posix_spawn`, which copies none of the test's
//! memory. Where the command's environment was cleared, or its `PATH` set, and
//! its program is a bare name, std forks instead, at twice the cost.

use std::ffi::OsStr;
use std::process::Command;

/// `program`, started by the path of the file that `path` has for it. The
/// program itself is still told the name.
///
/// A name stays a name where `path` has no such file, or has a relative entry
/// before it, which means the directory the command runs in. It stays one on
/// Windows, which has no fork.
pub fn command(path: &OsStr, program: &OsStr) -> Command {
    #[cfg(unix)]
    if let Some(file) = file_on(path, program) {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new(file);
        command.arg0(program);
        return command;
    }
    #[cfg(not(unix))]
    let _ = path;
    Command::new(program)
}

#[cfg(unix)]
fn file_on(path: &OsStr, program: &OsStr) -> Option<std::path::PathBuf> {
    use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
    if program.as_bytes().contains(&b'/') {
        return None;
    }
    std::env::split_paths(path)
        .take_while(|dir| dir.is_absolute())
        .map(|dir| dir.join(program))
        .find(|file| {
            file.metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}
