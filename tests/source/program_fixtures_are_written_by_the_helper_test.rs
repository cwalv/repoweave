//! A fixture program is written by `common::write_executable`, never by
//! `fs::write` followed by a mode change.
//!
//! Exec fails with ETXTBSY while any process holds the file open for writing,
//! and a write handle this process held is inherited by every child another
//! test thread forks until that child execs. A script written in this
//! process and run at once is refused at random under a parallel runner; the
//! helper writes it through a child process instead.
//!
//! The scan reads every `.rs` file under `tests/`, line by line, skipping
//! lines that are comments. A site is a line that gives a file a mode which
//! may carry an execute bit:
//!
//! - `from_mode(` or `.set_mode(` whose argument on that line is anything but
//!   one octal literal with no execute bit: a literal with one, or a mode
//!   computed from other values, which the scan cannot read;
//! - `chmod` in a string a test spawns, given `+x` or an octal mode with an
//!   execute bit.
//!
//! Each exemption names one site by file and text, with why it is not a
//! program this process writes and runs. It does not see a program written
//! with no mode change at all, such as `fs::write` over a file the helper
//! already made executable, nor a mode set through an API other than these.

use std::path::{Path, PathBuf};

/// Sites that give a file an execute bit or a computed mode and are not a
/// program this process writes and then runs, and why. Each names one line
/// by its file and a piece of its text.
const NOT_A_PROGRAM: &[(&str, &str, &str)] = &[
    (
        "tests/doctor/standalone_member_repair_test.rs",
        "std::fs::set_permissions(&owner, std::fs::Permissions::from_mode(mode))",
        "makes the directory above a clone unwritable so its rename fails, and writable again",
    ),
    (
        "tests/doctor/repairs_behind_a_link_test.rs",
        "std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))",
        "gives a member's README the write bit, or the lack of one, that a repair would change",
    ),
    (
        "tests/vcs/jj_write_race_test.rs",
        "std::fs::set_permissions(at, std::fs::Permissions::from_mode(mode))",
        "makes a checkout's directory unwritable so a landing fails on a file in it, and writable again",
    ),
    (
        "tests/integrations/read_only_reference_test.rs",
        "from_mode(dir_mode & !0o222)",
        "makes a member's directory unwritable so a settle fails to create a file in it",
    ),
    (
        "tests/integrations/read_only_reference_test.rs",
        "from_mode(dir_mode))",
        "gives that directory back the mode it had",
    ),
    (
        "tests/weave/refusal_repair_test.rs",
        "from_mode(0o700)",
        "gives a directory the test made unreadable its owner's access back, so a removal can empty it",
    ),
    (
        "tests/weave/nested_clone_removal_test.rs",
        "set_permissions(dir, std::fs::Permissions::from_mode(mode))",
        "closes a directory of a checkout to its owner, or opens it again",
    ),
    (
        "tests/vcs/jj_undo_protections_test.rs",
        "std::fs::set_permissions(closed, std::fs::Permissions::from_mode(mode))",
        "closes a directory of a checkout to its owner, and opens it again",
    ),
    (
        "tests/common/mod.rs",
        "&& chmod 555 \\\"$2\\\"",
        "the helper itself: the copy and its mode are made by a child process",
    ),
    (
        "tests/process/plugins_dispatch_test.rs",
        "set_permissions(&broken, fs::Permissions::from_mode(0o755))",
        "a directory named like a plugin, so the spawn fails",
    ),
    (
        "tests/sync/land_drift_test.rs",
        "perms.set_mode(perms.mode() | 0o111)",
        "sets the mode of a tracked data file to test what the VCS reads of it",
    ),
    (
        "tests/sync/land_drift_test.rs",
        "perms.set_mode(mode);",
        "sets the mode of a tracked data file to test what the VCS reads of it",
    ),
    (
        "tests/sync/land_drift_test.rs",
        "set_permissions(&path, std::fs::Permissions::from_mode(0o755))",
        "sets the mode of tracked data files the checkout does not read an execute bit of",
    ),
    (
        "tests/sync/land_drift_test.rs",
        "set_permissions(&sub, std::fs::Permissions::from_mode(0o555))",
        "makes a directory unwritable",
    ),
    (
        "tests/sync/land_test.rs",
        "set_permissions(&dir, std::fs::Permissions::from_mode(0o555))",
        "makes a directory read-only, as Go's module cache is",
    ),
    (
        "tests/docs/doc_claims_bazel_overlay_test.rs",
        "set_permissions(outputs.join(\"bin\"), std::fs::Permissions::from_mode(0o555))",
        "makes a directory of a build's output tree read-only, as Bazel leaves its outputs",
    ),
    (
        "tests/docs/doc_claims_bazel_overlay_test.rs",
        "set_permissions(outputs.join(\"bin\"), std::fs::Permissions::from_mode(0o755))",
        "restores that directory's mode so the temp directory can be removed",
    ),
    (
        "tests/sync/land_drift_test.rs",
        "set_permissions(&sub, std::fs::Permissions::from_mode(0o755))",
        "restores a directory's mode so the temp directory can be removed",
    ),
    (
        "tests/sync/land_drift_test.rs",
        "set_permissions(dir, std::fs::Permissions::from_mode(mode))",
        "makes a directory writable or not",
    ),
    (
        "tests/weave/workweave_create_rollback_test.rs",
        "chmod 500 '{}'",
        "a hook makes a directory unwritable",
    ),
    (
        "tests/weave/workweave_create_rollback_test.rs",
        "chmod 500 ro",
        "a hook makes a directory unwritable",
    ),
    (
        "tests/weave/workweave_create_rollback_test.rs",
        "set_permissions(dir, std::fs::Permissions::from_mode(0o755))",
        "gives that directory back its mode",
    ),
    (
        "tests/weave/workweave_test.rs",
        "chmod 500",
        "a hook git runs makes a directory unwritable",
    ),
    (
        "tests/weave/workweave_test.rs",
        "set_permissions(&refs_heads, std::fs::Permissions::from_mode(0o755))",
        "restores a directory's mode so the temp directory can be removed",
    ),
    (
        "tests/integrations/read_only_reference_test.rs",
        "set_permissions(&file, std::fs::Permissions::from_mode(0o755))",
        "the mode a seed repository records for its script; the repository's \
         own checkout is what runs, not this process's write",
    ),
    (
        "tests/integrations/read_only_reference_test.rs",
        "from_mode(mode & !0o222)",
        "clears write bits on tracked files, keeping whatever else they had",
    ),
    (
        "tests/vcs/shared_file_conformance_test.rs",
        "permissions.set_mode(if writable {",
        "adds or clears write bits, keeping whatever else the file had",
    ),
    (
        "tests/scenario/scenario_harness_test/scenarios.rs",
        "chmod +x \\\"$d/pre-rebase\\\"",
        "the shell git runs for the alias writes the hook and its mode; this \
         process never holds it open",
    ),
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read dir").flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn has_execute_bit(octal: &str) -> bool {
    octal
        .chars()
        .filter_map(|c| c.to_digit(8))
        .any(|digit| digit & 1 == 1)
}

/// What follows `call` on `line` up to its closing parenthesis, or to the end
/// of the line where the argument continues below.
fn argument_after<'a>(line: &'a str, call: &str) -> Option<&'a str> {
    let rest = &line[line.find(call)? + call.len()..];
    let mut depth = 0usize;
    for (at, c) in rest.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(&rest[..at]),
            ')' => depth -= 1,
            _ => {}
        }
    }
    Some(rest)
}

fn mode_may_execute(argument: &str) -> bool {
    let argument = argument.trim();
    match argument.strip_prefix("0o") {
        Some(digits) if !digits.is_empty() && digits.chars().all(|c| c.is_digit(8)) => {
            has_execute_bit(digits)
        }
        _ => true,
    }
}

fn chmod_may_execute(line: &str) -> bool {
    line.match_indices("chmod ").any(|(at, _)| {
        let operand = line[at + "chmod ".len()..]
            .split_whitespace()
            .next()
            .unwrap_or("");
        let operand = operand.trim_matches(|c| c == '"' || c == '\\');
        operand.ends_with("+x")
            || (!operand.is_empty()
                && operand.chars().all(|c| c.is_digit(8))
                && has_execute_bit(operand))
    })
}

/// The lines of `text`, numbered from one, that give a file a mode which may
/// carry an execute bit.
fn executable_mode_lines(text: &str) -> Vec<(usize, &str)> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim_start().starts_with("//"))
        .filter(|(_, line)| {
            ["from_mode(", ".set_mode("]
                .iter()
                .any(|call| argument_after(line, call).is_some_and(mode_may_execute))
                || chmod_may_execute(line)
        })
        .map(|(n, line)| (n + 1, line))
        .collect()
}

#[test]
fn the_scan_reads_execute_bits_and_computed_modes_and_spares_the_rest() {
    let text = "\
a(from_mode(0o755));
b(from_mode(0o644));
c(from_mode(0o000));
d(from_mode(0o700));
e(from_mode(mode));
perms.set_mode(perms.mode() | 0o111);
perms.set_mode(0o600);
set_mode(a(), \"y\", \"main\"),
\"chmod +x \\\"$d/hook\\\"\"
\"chmod 500 dir\"
\"chmod 644 file\"
// chmod +x in a comment
update-index --chmod=+x run.sh";
    let flagged: Vec<usize> = executable_mode_lines(text)
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    assert_eq!(flagged, vec![1, 4, 5, 6, 9, 10]);
}

#[test]
fn no_test_writes_a_program_with_fs_write_and_a_mode_change() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&root.join("tests"), &mut files);
    files.sort();
    assert!(
        files
            .iter()
            .any(|f| f.ends_with("tests/sync/land_drift_test.rs")),
        "the scan did not reach a file it must read"
    );

    let mut found = Vec::new();
    let mut matched = vec![0usize; NOT_A_PROGRAM.len()];
    for file in &files {
        let rel = file
            .strip_prefix(&root)
            .expect("under the crate")
            .to_string_lossy()
            .replace('\\', "/");
        if rel.ends_with("program_fixtures_are_written_by_the_helper_test.rs") {
            continue;
        }
        let text = std::fs::read_to_string(file).expect("read test source");
        for (n, line) in executable_mode_lines(&text) {
            let exempt = NOT_A_PROGRAM
                .iter()
                .position(|(path, site, _)| *path == rel && line.contains(site));
            match exempt {
                Some(entry) => matched[entry] += 1,
                None => found.push(format!("{rel}:{n}: {}", line.trim())),
            }
        }
    }
    assert!(
        found.is_empty(),
        "write a fixture program with `common::write_executable`; these give a file \
         an execute bit, or a mode the scan cannot read, outside it:\n{}",
        found.join("\n")
    );
    let stale: Vec<String> = NOT_A_PROGRAM
        .iter()
        .zip(&matched)
        .filter(|(_, count)| **count != 1)
        .map(|((path, site, _), count)| format!("{path}: `{site}` matched {count} sites"))
        .collect();
    assert!(
        stale.is_empty(),
        "each exemption names exactly one site:\n{}",
        stale.join("\n")
    );
}

/// The scan cannot see a program rewritten with no mode change, so the
/// helper closes that route: what it writes has no write bit, and an
/// `fs::write` over it fails at once rather than racing a fork for an
/// ETXTBSY. Rewriting it through the helper works. Root writes past the
/// mode, so there the property does not hold and the test says so.
#[cfg(unix)]
#[test]
fn a_program_the_helper_wrote_refuses_a_direct_rewrite_and_takes_one_through_the_helper() {
    let euid = crate::common::cleared_env::command("id")
        .arg("-u")
        .output()
        .expect("id runs");
    if String::from_utf8_lossy(&euid.stdout).trim() == "0" {
        crate::common::report_skip("running as root, which writes past a file's mode");
        return;
    }
    let dir = crate::common::tempdir().expect("tempdir");
    let stub = dir.path().join("cargo");
    crate::common::write_executable(&stub, "#!/bin/sh\nexit 3\n");

    let direct = std::fs::write(&stub, "#!/bin/sh\nexit 0\n");
    assert_eq!(
        direct.map_err(|e| e.kind()),
        Err(std::io::ErrorKind::PermissionDenied),
        "a direct write over a helper-made program must fail"
    );

    crate::common::write_executable(&stub, "#!/bin/sh\nexit 4\n");
    let ran = crate::common::cleared_env::command(&stub)
        .status()
        .expect("runs");
    assert_eq!(ran.code(), Some(4), "the helper's rewrite is what runs");
}
