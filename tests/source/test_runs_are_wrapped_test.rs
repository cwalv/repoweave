//! Every run of the suite on unix goes through one environment.
//!
//! `.config/nextest.toml` wraps each test in `scripts/nextest-env.sh`, so a
//! `cargo nextest run` anywhere gets it. `cargo test` has no such
//! configuration, and `scripts/ci-local.sh` clears the environment for the
//! stage that runs it. A script or workflow that starts either another way
//! reads the git configuration of whoever ran it.
//!
//! Structural: the population is every file under `scripts/` and
//! `.github/workflows/` (`release.yml`, which dist owns, excepted), so a new
//! script is held to the rule without this file hearing about it. Commands
//! that only build (`--no-run`) or list are not runs.

use std::path::{Path, PathBuf};

const THE_GATE: &str = "scripts/ci-local.sh";

const EXCEPTIONS: &[(&str, &str)] = &[
    (
        ".github/workflows/windows-tests.yml",
        "Windows has no wrapper: the wrapper is a POSIX shell script",
    ),
    (
        "scripts/jj-suite.sh",
        "it names the wrapping configuration and starts from scripts/stage-env.sh",
    ),
];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn files_in(dir: &str) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(root().join(dir))
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            (entry.path().is_file() && name != "release.yml").then(|| format!("{dir}/{name}"))
        })
        .collect();
    found.sort();
    found
}

fn starts_a_run(line: &str) -> bool {
    let line = line.trim_start();
    if line.starts_with('#') || line.contains("--no-run") {
        return false;
    }
    let words: Vec<&str> = line.split_whitespace().collect();
    words.windows(3).any(|w| {
        w[0] == "cargo"
            && match (w[1], w[2]) {
                ("nextest", "run") => true,
                (tool, _) => tool == "test" || (tool.starts_with('+') && w[2] == "test"),
            }
    })
}

#[test]
fn no_script_or_workflow_starts_the_suite_outside_the_wrapped_path() {
    let mut offenders = Vec::new();
    for file in files_in("scripts")
        .into_iter()
        .chain(files_in(".github/workflows"))
    {
        if file == THE_GATE || EXCEPTIONS.iter().any(|(path, _)| *path == file) {
            continue;
        }
        let text = std::fs::read_to_string(root().join(&file)).unwrap_or_default();
        for (number, line) in text.lines().enumerate() {
            if starts_a_run(line) {
                offenders.push(format!("{file}:{}: {}", number + 1, line.trim()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "these start nextest or cargo test outside scripts/ci-local.sh; run them through it:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn each_exception_still_starts_a_run() {
    for (file, reason) in EXCEPTIONS {
        let text = std::fs::read_to_string(root().join(file)).unwrap();
        assert!(
            text.lines().any(starts_a_run),
            "{file} no longer starts a run, so its exception ({reason}) is stale: remove it"
        );
    }
}

#[test]
fn nextest_wraps_every_test_on_unix_only() {
    let config = std::fs::read_to_string(root().join(".config/nextest.toml")).unwrap();
    for needed in [
        "command = 'scripts/nextest-env.sh'",
        "platform = 'cfg(unix)'",
        "filter = 'all()'",
        "run-wrapper = 'test-env'",
    ] {
        assert!(
            config.contains(needed),
            ".config/nextest.toml lacks `{needed}`"
        );
    }
    assert!(Path::new(&root().join("scripts/nextest-env.sh")).is_file());
}

#[cfg(unix)]
#[test]
fn the_wrapper_is_executable() {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(root().join("scripts/nextest-env.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert!(
        mode & 0o111 != 0,
        "scripts/nextest-env.sh is not executable"
    );
}
