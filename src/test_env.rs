//! The environment every command a unit test spawns starts from: nothing the
//! machine running the suite exported, plus an allowlist. The integration
//! suite's twin is `tests/common/cleared_env.rs`; the two lists are one list
//! and `tests/source/cleared_env_test.rs` holds them equal.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::test_home::TestHome;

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
    "LLVM_PROFILE_FILE",
];

pub(crate) const TEST_IDENTITY: (&str, &str) = ("rwv test", "test@rwv.invalid");

pub(crate) fn homes_dir() -> PathBuf {
    static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        let raw = std::env::temp_dir();
        let resolved = crate::path_spelling::resolve(&raw)
            .unwrap_or_else(|e| panic!("temp dir {} does not resolve: {e:#}", raw.display()));
        if let Some(message) = inside_weave(&resolved) {
            panic!("{message}");
        }
        resolved.join("rwv-unit-tests-home")
    })
    .clone()
}

pub(crate) fn inside_weave(temp_root: &Path) -> Option<String> {
    crate::workspace::enclosing_weaves(temp_root, crate::workspace::WeaveSearch::IncludingPath)
        .next()
        .map(|dir| {
            format!(
                "TMPDIR={} is inside a weave: {} holds projects/, so rwv run in a test fixture would resolve to it. Point TMPDIR at a directory with no projects/ at or above it.",
                temp_root.display(),
                dir.display()
            )
        })
}

/// The home the current thread's commands share.
pub(crate) fn fresh_home() -> PathBuf {
    thread_local! {
        static HOME: TestHome = TestHome::create(&homes_dir(), TEST_IDENTITY);
    }
    HOME.with(|home| home.path().to_owned())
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
    let mut env = vec![("RUSTC_WRAPPER".into(), OsString::new())];
    env.extend(std::env::vars_os().filter(|(name, _)| passes_through(name)));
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
    env.push((
        "RWV_TEST_FSYNC".into(),
        std::env::var_os("RWV_TEST_FSYNC").unwrap_or_else(|| "0".into()),
    ));
    env
}

/// Clears `cmd`'s environment and applies the allowlist under a fresh home.
/// Variables set on `cmd` afterwards override the allowlist's.
pub(crate) fn clear(cmd: &mut Command) -> &mut Command {
    cmd.env_clear().envs(allowed_env(&fresh_home()))
}

/// A new command for `program` from the cleared environment.
pub(crate) fn command(program: impl AsRef<OsStr>) -> Command {
    command_on(std::env::var_os("PATH").unwrap_or_default(), program)
}

/// [`command`] with `path` as its `PATH`, on which `program` is found too.
pub(crate) fn command_on(path: impl AsRef<OsStr>, program: impl AsRef<OsStr>) -> Command {
    let mut cmd = crate::by_path::command(path.as_ref(), program.as_ref());
    clear(&mut cmd).env("PATH", path);
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_temp_root_under_a_weave_is_named_as_such() {
        let weave = crate::tempdir().unwrap();
        std::fs::create_dir_all(weave.path().join("projects")).unwrap();
        let nested = weave.path().join("tmp");
        let message = inside_weave(&nested).expect("a root under projects/ is refused");
        assert!(message.contains("is inside a weave"), "{message}");
        assert!(
            message.contains(&*weave.path().to_string_lossy()),
            "{message}"
        );
        let bare = crate::tempdir().unwrap();
        assert_eq!(inside_weave(bare.path()), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_is_started_by_the_path_its_own_path_has_for_it() {
        assert!(Path::new(command("git").get_program()).is_absolute());
        let dir = crate::tempdir().unwrap();
        let own = dir.path().join("git");
        crate::write_executable(&own, "#!/bin/sh\necho own\n");
        let mut git = command_on(dir.path(), "git");
        assert_eq!(git.get_program(), own);
        assert_eq!(git.output().unwrap().stdout, b"own\n");
    }

    #[test]
    fn a_thread_home_is_removed_when_its_thread_ends() {
        let home = std::thread::spawn(fresh_home).join().unwrap();
        assert!(!home.exists(), "{} outlived its thread", home.display());
        let home = std::thread::spawn(|| {
            let home = fresh_home();
            std::panic::panic_any(home);
        })
        .join()
        .unwrap_err()
        .downcast::<PathBuf>()
        .unwrap();
        assert!(
            !home.exists(),
            "{} outlived its panicked thread",
            home.display()
        );
    }

    #[test]
    fn a_home_whose_thread_is_still_alive_is_removed_as_the_process_exits() {
        const CHILD: &str = "RWV_TEST_PARK_A_HOME";
        const SAYS: &str = "parked home: ";
        if std::env::var_os(CHILD).is_some() {
            let (send, receive) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                send.send(fresh_home()).unwrap();
                loop {
                    std::thread::park();
                }
            });
            println!("\n{SAYS}{}", receive.recv().unwrap().display());
            return;
        }
        let (_, module) = module_path!().split_once("::").unwrap();
        let test = "a_home_whose_thread_is_still_alive_is_removed_as_the_process_exits";
        let out = command(std::env::current_exe().unwrap())
            .args(["--exact", &format!("{module}::{test}"), "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let home = stdout
            .lines()
            .find_map(|line| line.strip_prefix(SAYS))
            .unwrap_or_else(|| panic!("the child named no home: {out:?}"));
        assert!(out.status.success(), "{out:?}");
        assert!(
            !Path::new(home).exists(),
            "{home} outlived the process that made it"
        );
    }
}
