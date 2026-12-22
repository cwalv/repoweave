//! The environment every command a test spawns starts from: nothing the
//! machine running the suite exported, plus an allowlist.
//!
//! An inherited variable is an input the test did not choose. `HOME` and
//! `XDG_CONFIG_HOME` make git read, and `git config --global` write, the
//! operator's own config; `GIT_DIR` under a hook points every git at the
//! outer repository; an identity the host supplies hides a fixture that never
//! set one. So a spawned command gets `PATH`, the temp directory, a `HOME` of
//! its own holding a fixed identity, the variables the platform needs to
//! start a program, and the toolchain locations a nested cargo needs, and
//! nothing else unless the test names it.
//!
//! `RWV_TEST_FSYNC` is `0` in it, which makes a test build of rwv skip its
//! publish fsyncs, unless the process computing the environment holds its own
//! value: the kill-matrix stage holds `1`.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

pub const PASSED_THROUGH: &[&str] = &[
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
    "LLVM_PROFILE_FILE",
];

/// The variable that turns rwv's publish fsyncs off in a test build.
pub const FSYNC_SWITCH: &str = "RWV_TEST_FSYNC";

pub const TEST_IDENTITY: (&str, &str) = ("rwv test", "test@rwv.invalid");

/// The home the current thread's commands share: a directory under the
/// suite's temp root whose global git config holds [`TEST_IDENTITY`] and `core.fsync = none`,
/// nothing else. The test that runs on this thread owns it; it is removed when
/// the thread ends, a panic included.
pub fn fresh_home() -> PathBuf {
    thread_local! {
        static HOME: ThreadHome = ThreadHome::create();
    }
    HOME.with(|home| home.path.clone())
}

fn homes_dir() -> PathBuf {
    super::temp_root().join("rwv-tests-home")
}

struct ThreadHome {
    path: PathBuf,
    owned: bool,
}

impl ThreadHome {
    fn create() -> Self {
        if let Some(inherited) = inherited_home() {
            return ThreadHome {
                path: inherited,
                owned: false,
            };
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let home = homes_dir().join(format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&home).expect("create a test home");
        std::fs::write(
            home.join(".gitconfig"),
            format!(
                "[user]\n\tname = {}\n\temail = {}\n[core]\n\tfsync = none\n",
                TEST_IDENTITY.0, TEST_IDENTITY.1
            ),
        )
        .expect("write the test home's git config");
        ThreadHome {
            path: home,
            owned: true,
        }
    }
}

impl Drop for ThreadHome {
    fn drop(&mut self) {
        if self.owned {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

/// The home of the test that spawned this process, when it did so through
/// [`cleared`]. The spawning test removes it; a process that made its own
/// would leave it behind whenever its one test ran on the main thread, whose
/// thread-locals are not dropped at exit.
fn inherited_home() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    (home.parent() == Some(homes_dir().as_path()) && home.is_dir()).then_some(home)
}

pub fn passes_through(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    PASSED_THROUGH.iter().any(|listed| {
        if cfg!(windows) {
            listed.eq_ignore_ascii_case(&name)
        } else {
            *listed == name
        }
    })
}

fn toolchain_dir(
    parent: &[(OsString, OsString)],
    var: &str,
    under_home: &str,
) -> Option<(OsString, OsString)> {
    let inherited = |name: &str| {
        parent
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    };
    let dir = inherited(var).or_else(|| {
        inherited("HOME")
            .or_else(|| inherited("USERPROFILE"))
            .map(|home| Path::new(&home).join(under_home).into_os_string())
    })?;
    Some((var.into(), dir))
}

pub const TOOL_CACHES: &[(&str, &str)] = &[
    ("GOCACHE", "go-build"),
    ("GOMODCACHE", "go-mod"),
    ("GOPATH", "go-path"),
    ("UV_CACHE_DIR", "uv"),
    ("npm_config_cache", "npm"),
    ("npm_config_store_dir", "pnpm-store"),
    ("YARN_CACHE_FOLDER", "yarn"),
    ("PIP_CACHE_DIR", "pip"),
];

/// Each tool's cache under one root the suite shares, so a cache stays warm
/// across commands without reaching the operator's.
fn tool_caches() -> Vec<(OsString, OsString)> {
    let root = super::temp_root().join("rwv-tests-tool-cache");
    TOOL_CACHES
        .iter()
        .map(|(var, dir)| ((*var).into(), root.join(dir).into_os_string()))
        .collect()
}

/// The allowlist, with `home` as the command's `HOME`.
pub fn allowed_env(home: &Path) -> Vec<(OsString, OsString)> {
    allowed_env_from(&std::env::vars_os().collect::<Vec<_>>(), home)
}

/// [`allowed_env`] as a process whose own environment is `parent` would
/// compute it.
///
/// A cargo it spawns compiles with no wrapper, whatever the parent or the
/// toolchain's config names: a compiler cache's server, started from a
/// test's command, would outlive the test holding its temp directory.
pub fn allowed_env_from(parent: &[(OsString, OsString)], home: &Path) -> Vec<(OsString, OsString)> {
    let mut env = vec![("RUSTC_WRAPPER".into(), OsString::new())];
    env.extend(
        parent
            .iter()
            .filter(|(name, _)| passes_through(name))
            .cloned(),
    );
    env.extend(toolchain_dir(parent, "CARGO_HOME", ".cargo"));
    env.extend(toolchain_dir(parent, "RUSTUP_HOME", ".rustup"));
    env.push(("PATH".into(), super::path_finding_this_rwv()));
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
    env.push((
        FSYNC_SWITCH.into(),
        parent
            .iter()
            .find(|(name, _)| name == FSYNC_SWITCH)
            .map_or_else(|| "0".into(), |(_, value)| value.clone()),
    ));
    env.push(("GIT_EDITOR".into(), "true".into()));
    env.push(("GIT_SEQUENCE_EDITOR".into(), "true".into()));
    env.extend(tool_caches());
    env.extend(
        super::git_config_env(&[])
            .into_iter()
            .map(|(k, v)| (k.into(), v.into())),
    );
    env
}

/// `cmd` with its environment cleared and the allowlist applied, under a
/// [`fresh_home`]. A variable the test sets afterwards overrides the
/// allowlist's.
pub fn cleared(mut cmd: Command) -> Command {
    cmd.env_clear().envs(allowed_env(&fresh_home()));
    cmd
}

/// [`cleared`] over a new command for `program`.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    cleared(Command::new(program))
}

/// [`cleared`] for an `assert_cmd` command.
pub fn cleared_assert(mut cmd: assert_cmd::Command) -> assert_cmd::Command {
    cmd.env_clear().envs(allowed_env(&fresh_home()));
    cmd
}
