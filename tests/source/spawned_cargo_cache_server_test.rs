//! A cargo a test spawns compiles through no wrapper, so no compiler-cache
//! server it would start outlives the test holding the test's temp
//! directory as its working state.
#![cfg(target_os = "linux")]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::common;
use crate::common::cleared_env;

/// Starts a detached process that outlives the compile, as a cache client
/// starting its server does, then runs the compile.
const SERVER_STARTING_WRAPPER: &str =
    "#!/bin/sh\n(cd / && exec sleep 300) >/dev/null 2>&1 </dev/null &\nexec \"$@\"\n";

fn write_crate(dir: &Path) {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"cache-server-probe\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/lib.rs"), "").unwrap();
}

fn processes_holding(dir: &Path) -> Vec<u32> {
    let needle = dir.as_os_str().as_encoded_bytes();
    let own = std::process::id();
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| *pid != own)
        .filter(|pid| {
            let proc_dir = PathBuf::from(format!("/proc/{pid}"));
            let environ = std::fs::read(proc_dir.join("environ")).unwrap_or_default();
            let in_environ = environ.windows(needle.len()).any(|w| w == needle);
            let in_cwd = std::fs::read_link(proc_dir.join("cwd"))
                .is_ok_and(|cwd| cwd.as_os_str().as_encoded_bytes().starts_with(needle));
            in_environ || in_cwd
        })
        .collect()
}

fn stop(pids: &[u32]) {
    for pid in pids {
        let _ = cleared_env::command("kill").arg(pid.to_string()).status();
    }
}

struct Fixture {
    root: tempfile::TempDir,
    wrapper: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = common::tempdir().expect("tempdir");
        write_crate(&root.path().join("probe"));
        let wrapper = root.path().join("cache-wrapper");
        common::write_executable(&wrapper, SERVER_STARTING_WRAPPER);
        Fixture { root, wrapper }
    }

    fn build(&self, parent: &[(OsString, OsString)], wrapper: Option<&Path>) -> Output {
        Command::new("cargo")
            .env_clear()
            .envs(cleared_env::allowed_env_from(
                parent,
                &cleared_env::fresh_home(),
            ))
            .args(["build", "--offline"])
            .current_dir(self.root.path().join("probe"))
            .env("CARGO_TARGET_DIR", self.root.path().join("target"))
            .envs(wrapper.map(|wrapper| ("RUSTC_WRAPPER", wrapper)))
            .output()
            .expect("cargo should start")
    }

    fn left_behind(&self, out: &Output) -> Vec<u32> {
        let found = processes_holding(self.root.path());
        stop(&found);
        assert!(
            out.status.success(),
            "probe build failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        found
    }
}

fn parent_with(extra: &[(&str, &Path)]) -> Vec<(OsString, OsString)> {
    let mut parent: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(name, _)| !extra.iter().any(|(var, _)| name == *var))
        .collect();
    parent.extend(
        extra
            .iter()
            .map(|(var, value)| ((*var).into(), value.as_os_str().to_owned())),
    );
    parent
}

#[test]
fn a_wrapper_the_suite_runs_under_starts_nothing_from_a_spawned_cargo() {
    let control = Fixture::new();
    let named = control.build(&parent_with(&[]), Some(&control.wrapper));
    assert!(
        !control.left_behind(&named).is_empty(),
        "control: a build naming the wrapper must leave its stand-in server running"
    );

    let fixture = Fixture::new();
    let parent = parent_with(&[("RUSTC_WRAPPER", &fixture.wrapper)]);
    let out = fixture.build(&parent, None);
    let found = fixture.left_behind(&out);
    assert!(
        found.is_empty(),
        "a cargo spawned from the cleared environment ran the suite's wrapper, \
         which left pids {found:?} holding the test's temp directory"
    );
}

#[test]
fn a_wrapper_the_toolchain_config_names_starts_nothing_from_a_spawned_cargo() {
    let fixture = Fixture::new();
    let cargo_home = fixture.root.path().join("cargo-home");
    std::fs::create_dir_all(&cargo_home).unwrap();
    std::fs::write(
        cargo_home.join("config.toml"),
        format!(
            "[build]\nrustc-wrapper = \"{}\"\n",
            fixture.wrapper.display()
        ),
    )
    .unwrap();

    let parent = parent_with(&[("CARGO_HOME", &cargo_home)]);
    let out = fixture.build(&parent, None);
    let found = fixture.left_behind(&out);
    assert!(
        found.is_empty(),
        "a cargo spawned from the cleared environment ran the wrapper its \
         config names, which left pids {found:?} holding the test's temp directory"
    );
}
