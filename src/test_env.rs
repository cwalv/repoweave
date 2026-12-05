//! The environment every command a unit test spawns starts from: nothing the
//! machine running the suite exported, plus an allowlist. The integration
//! suite's twin is `tests/common/cleared_env.rs`; the two lists are one list
//! and `tests/source/cleared_env_test.rs` holds them equal.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const PASSED_THROUGH: &[&str] = &[
    "TMPDIR",
    "TEMP",
    "TMP",
    "SystemRoot",
    "SYSTEMROOT",
    "windir",
    "SystemDrive",
    "PATHEXT",
    "ComSpec",
    "RUSTUP_TOOLCHAIN",
    "RUSTC_WRAPPER",
    "LLVM_PROFILE_FILE",
    "RUST_BACKTRACE",
    "RWV_TEST_GIT_TRACE",
    "RWV_TEST_PAUSE_TRACE",
];

pub(crate) const PASSED_THROUGH_PREFIXES: &[&str] = &["SCCACHE_", "RWV_CACHE_"];

pub(crate) const TEST_IDENTITY: (&str, &str) = ("rwv test", "test@example.invalid");

fn fresh_home() -> PathBuf {
    static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let root = ROOT.get_or_init(|| {
        let raw = std::env::temp_dir();
        crate::path_spelling::resolve(&raw)
            .unwrap_or_else(|e| panic!("temp dir {} does not resolve: {e:#}", raw.display()))
            .join("rwv-unit-tests-home")
    });
    let home = root.join(format!(
        "{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&home).expect("create a test home");
    std::fs::write(
        home.join(".gitconfig"),
        format!(
            "[user]\n\tname = {}\n\temail = {}\n",
            TEST_IDENTITY.0, TEST_IDENTITY.1
        ),
    )
    .expect("write the test home's git config");
    home
}

fn toolchain_dir(var: &str, under_home: &str) -> Option<(OsString, OsString)> {
    let dir = std::env::var_os(var).or_else(|| {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(|home| Path::new(&home).join(under_home).into_os_string())
    })?;
    Some((var.into(), dir))
}

fn allowed_env(home: &Path) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(name, _)| {
            let name = name.to_string_lossy();
            PASSED_THROUGH.contains(&name.as_ref())
                || PASSED_THROUGH_PREFIXES
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
        })
        .collect();
    env.extend(toolchain_dir("CARGO_HOME", ".cargo"));
    env.extend(toolchain_dir("RUSTUP_HOME", ".rustup"));
    env.extend(std::env::var_os("PATH").map(|path| ("PATH".into(), path)));
    env.push(("HOME".into(), home.into()));
    env.push(("USERPROFILE".into(), home.into()));
    match std::env::var_os("GIT_CONFIG_SYSTEM") {
        Some(system) => env.push(("GIT_CONFIG_SYSTEM".into(), system)),
        None => env.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into())),
    }
    env.push(("GIT_TERMINAL_PROMPT".into(), "0".into()));
    env
}

/// Clears `cmd`'s environment and applies the allowlist under a fresh home.
/// Variables set on `cmd` afterwards override the allowlist's.
pub(crate) fn clear(cmd: &mut Command) -> &mut Command {
    cmd.env_clear().envs(allowed_env(&fresh_home()))
}

/// A new command for `program` from the cleared environment.
pub(crate) fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    clear(&mut cmd);
    cmd
}
