//! The environment every command a unit test spawns starts from: nothing the
//! machine running the suite exported, plus an allowlist. The integration
//! suite's twin is `tests/common/cleared_env.rs`; the two lists are one list
//! and `tests/source/cleared_env_test.rs` holds them equal.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const PASSED_THROUGH: &[&str] = &[
    "TMPDIR",
    "TEMP",
    "TMP",
    "SystemRoot",
    "SystemDrive",
    "windir",
    "ComSpec",
    "PATHEXT",
    "ProgramData",
    "ProgramFiles",
    "RUSTUP_TOOLCHAIN",
    "RUSTC_WRAPPER",
    "RWV_CACHE_BIN",
    "RWV_CACHE_TMPDIR",
    "SCCACHE_SERVER_PORT",
    "SCCACHE_SERVER_UDS",
];

pub(crate) const TEST_IDENTITY: (&str, &str) = ("rwv test", "test@rwv.invalid");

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

fn passes_through(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    PASSED_THROUGH.iter().any(|listed| {
        if cfg!(windows) {
            listed.eq_ignore_ascii_case(&name)
        } else {
            *listed == name
        }
    })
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
        .filter(|(name, _)| passes_through(name))
        .collect();
    env.extend(toolchain_dir("CARGO_HOME", ".cargo"));
    env.extend(toolchain_dir("RUSTUP_HOME", ".rustup"));
    env.extend(std::env::var_os("PATH").map(|path| ("PATH".into(), path)));
    env.push(("HOME".into(), home.into()));
    env.push(("USERPROFILE".into(), home.into()));
    env.push(("XDG_CONFIG_HOME".into(), home.join(".config").into()));
    if cfg!(windows) {
        env.push(("APPDATA".into(), home.join("AppData/Roaming").into()));
        env.push(("LOCALAPPDATA".into(), home.join("AppData/Local").into()));
    }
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
