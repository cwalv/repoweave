//! `scripts/nextest-pinned.sh` makes the cargo-nextest the gate runs the
//! release `.config/nextest.toml` pins: it leaves a cargo-nextest of that
//! release alone, builds the pinned release into the cache for any other,
//! and refuses a build that does not report it. Every case runs the real
//! script over a stub `cargo-nextest` and a stub `cargo` that logs and fakes
//! `cargo install`.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;

fn script() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/nextest-pinned.sh")
}

fn pinned() -> String {
    let config = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".config/nextest.toml"),
    )
    .unwrap();
    config
        .lines()
        .find_map(|line| line.strip_prefix("nextest-version = \""))
        .and_then(|rest| rest.strip_suffix('"'))
        .expect(".config/nextest.toml pins a nextest-version")
        .to_owned()
}

fn reporting(version: &str) -> String {
    format!("#!/bin/sh\necho 'cargo-nextest {version} (0000000 2000-01-01)'\n")
}

/// A `cargo` that logs its argv to `log` and answers `install ... --root R
/// --version V` by putting a `cargo-nextest` reporting `$CARGO_FAKE_INSTALLS`
/// (the version asked for when unset) into `R/bin`.
fn stub_cargo(log: &Path) -> String {
    format!(
        "#!/bin/sh\n\
         printf '%s\\n' \"$*\" >> '{}'\n\
         [ \"$1\" = install ] || exit 0\n\
         while [ $# -gt 0 ]; do\n\
             case \"$1\" in --root) root=\"$2\";; --version) asked=\"$2\";; esac\n\
             shift\n\
         done\n\
         mkdir -p \"$root/bin\"\n\
         printf '#!/bin/sh\\necho \"cargo-nextest %s (0000000 2000-01-01)\"\\n' \"${{CARGO_FAKE_INSTALLS:-$asked}}\" > \"$root/bin/fake\"\n\
         install -m 755 \"$root/bin/fake\" \"$root/bin/cargo-nextest\"\n\
         rm \"$root/bin/fake\"\n",
        log.display()
    )
}

struct Case {
    out: Output,
    cargo_log: String,
    cache: PathBuf,
    _root: tempfile::TempDir,
}

fn run(on_path: Option<&str>, fake_installs: Option<&str>, args: &[&str]) -> Case {
    let root = common::tempdir().unwrap();
    let bin = root.path().join("bin");
    let cache = root.path().join("cache");
    let log = root.path().join("cargo.log");
    std::fs::create_dir_all(&bin).unwrap();
    common::write_executable(&bin.join("cargo"), stub_cargo(&log));
    if let Some(version) = on_path {
        common::write_executable(&bin.join("cargo-nextest"), reporting(version));
    }
    let mut cmd = common::cleared_env::command(script());
    cmd.args(args)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("RWV_NEXTEST_CACHE", &cache);
    if let Some(version) = fake_installs {
        cmd.env("CARGO_FAKE_INSTALLS", version);
    }
    let out = cmd.output().unwrap();
    let cargo_log = std::fs::read_to_string(&log).unwrap_or_default();
    Case {
        out,
        cargo_log,
        cache,
        _root: root,
    }
}

fn stdout(case: &Case) -> String {
    String::from_utf8_lossy(&case.out.stdout).into_owned()
}

fn stderr(case: &Case) -> String {
    String::from_utf8_lossy(&case.out.stderr).into_owned()
}

#[test]
fn the_pin_is_read_from_the_nextest_config() {
    let case = run(None, None, &["--print-version"]);
    assert!(case.out.status.success(), "{}", stderr(&case));
    assert_eq!(stdout(&case), format!("{}\n", pinned()));
    assert_eq!(case.cargo_log, "", "printing the pin installs nothing");
}

#[test]
fn a_cargo_nextest_of_the_pinned_release_on_path_is_used_as_it_is() {
    let case = run(Some(&pinned()), None, &[]);
    assert!(case.out.status.success(), "{}", stderr(&case));
    assert_eq!(stdout(&case), "");
    assert_eq!(case.cargo_log, "", "nothing was built");
    assert!(!case.cache.exists());
}

#[test]
fn a_cargo_nextest_of_another_release_is_not_used_and_the_pinned_one_is_built_into_the_cache() {
    for on_path in [None, Some("0.0.1")] {
        let case = run(on_path, None, &[]);
        assert!(case.out.status.success(), "{on_path:?}: {}", stderr(&case));
        let prefix = case.cache.join(pinned());
        assert_eq!(
            stdout(&case),
            format!("{}\n", common::native(prefix.join("bin")))
        );
        assert_eq!(
            case.cargo_log,
            format!(
                "install cargo-nextest --locked --version {} --root {}\n",
                pinned(),
                common::native(&prefix)
            ),
            "{on_path:?}"
        );
    }
}

#[test]
fn a_build_already_in_the_cache_is_not_built_again() {
    let root = common::tempdir().unwrap();
    let prefix = root.path().join(pinned());
    std::fs::create_dir_all(prefix.join("bin")).unwrap();
    common::write_executable(&prefix.join("bin/cargo-nextest"), reporting(&pinned()));
    let log = root.path().join("cargo.log");
    let bin = root.path().join("stubs");
    std::fs::create_dir_all(&bin).unwrap();
    common::write_executable(&bin.join("cargo"), stub_cargo(&log));
    let out = common::cleared_env::command(script())
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("RWV_NEXTEST_CACHE", root.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("{}\n", common::native(prefix.join("bin")))
    );
    assert!(!log.exists(), "cargo ran");
}

#[test]
fn a_build_that_does_not_report_the_pinned_release_is_refused() {
    let case = run(None, Some("0.0.1"), &[]);
    assert_eq!(case.out.status.code(), Some(1), "{}", stderr(&case));
    assert!(
        stderr(&case).contains(&format!("does not report {}", pinned())),
        "{}",
        stderr(&case)
    );
    assert_eq!(stdout(&case), "");
}
