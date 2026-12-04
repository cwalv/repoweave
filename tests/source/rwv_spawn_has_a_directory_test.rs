//! Tripwire: a test reaches the `rwv` binary only through `common::rwv()`,
//! `common::rwv_std()` or `common::rwv_binary()`.
//!
//! `rwv` resolves its workspace from the directory it starts in, so a spawn
//! that names none resolves from wherever the test process runs — the
//! developer's own seat. An operation stopped there refuses every such test,
//! and one that reaches a verb that writes writes into that weave. The two
//! command helpers start the child in a directory holding no workspace, so a
//! test that forgets to name its fixture finds none and fails; this scan keeps
//! a test from reaching the binary around them.
//!
//! SCOPE. Every `.rs` file under `tests/`, read whole, line-leading `//` lines
//! dropped. A line is a finding when it acquires the binary by
//! `cargo_bin("rwv")` or spawns `CARGO_BIN_EXE_rwv` directly. `common/mod.rs`
//! owns the acquisition. `rwv_binary()` hands out only a path: whoever runs it
//! names its directory, which this scan does not read.

use std::path::{Path, PathBuf};

const OWNER: &str = "tests/common/mod.rs";

/// This file quotes the needles, and `test_pause_build` compares the path it
/// is told cargo built against the one the suite spawns, so it must name both.
const EXEMPT: &[&str] = &[
    "tests/source/rwv_spawn_has_a_directory_test.rs",
    "tests/test_pause_build/test_pause_build_test.rs",
];

const NEEDLES: &[&str] = &[
    "cargo_bin(\"rwv\")",
    "cargo_bin::cargo_bin",
    "Command::new(env!(\"CARGO_BIN_EXE_rwv\")",
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read tests dir").flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn findings(rel: &str, text: &str) -> Vec<String> {
    if rel == OWNER || EXEMPT.contains(&rel) {
        return Vec::new();
    }
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim_start().starts_with("//"))
        .filter(|(_, line)| NEEDLES.iter().any(|needle| line.contains(needle)))
        .map(|(n, line)| format!("{rel}:{}: {}", n + 1, line.trim()))
        .collect()
}

#[test]
fn no_test_reaches_the_rwv_binary_around_the_helpers() {
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&package.join("tests"), &mut files);
    assert!(files.len() > 100, "the walk found {} files", files.len());

    let mut offenders = Vec::new();
    for file in &files {
        let rel = file
            .strip_prefix(package)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let text = std::fs::read_to_string(file).expect("readable source");
        offenders.extend(findings(&rel, &text));
    }
    assert!(
        offenders.is_empty(),
        "these lines reach the rwv binary without `common::rwv()`, `common::rwv_std()` or \
         `common::rwv_binary()`, so the child starts in the test process's directory:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_scan_reads_each_way_around_the_helpers() {
    for line in [
        "    assert_cmd::Command::cargo_bin(\"rwv\").unwrap()",
        "    let bin = assert_cmd::cargo::cargo_bin(\"rwv\");",
        "    Command::new(env!(\"CARGO_BIN_EXE_rwv\"))",
    ] {
        assert_eq!(findings("tests/x/y.rs", line).len(), 1, "{line}");
    }
    assert!(findings("tests/x/y.rs", "    // cargo_bin(\"rwv\")").is_empty());
    assert!(findings(OWNER, "cargo_bin(\"rwv\")").is_empty());
}
