//! Every child `rwv` starts is started through the fork guard, so a hold let
//! go is never shared with a child between its fork and its exec.
//!
//! Read from `src/` outside `src/bin/`: in a function that makes or is handed
//! a `std::process::Command` (`Command::new`, a function returning one, a
//! tool's `.command()`, a git command's `into_wrapped` or `into_suspended`,
//! a plugin's `build_command`), the child starts only through
//! `fork_guard`; and the one git command builder hands its starts to
//! `fork_guard::spawn`.

use crate::common;

use common::src_scan::{production_lines, SourceLine};

const MAKERS: &[&str] = &[
    "Command::new(",
    "-> Command",
    "-> std::process::Command",
    ".command()",
    "into_wrapped(",
    "into_suspended(",
    "build_command(",
];

const STARTS: &[&str] = &[".spawn()", ".status()", ".output()"];

/// The production lines of `src/` outside `src/bin/`, cut into functions at
/// each `fn` line, each with the name it opens.
fn functions() -> Vec<(String, Vec<SourceLine>)> {
    let mut out: Vec<(String, Vec<SourceLine>)> = Vec::new();
    for line in production_lines()
        .into_iter()
        .filter(|l| !l.file.starts_with("bin/"))
    {
        let trimmed = line.text.trim_start();
        let opens = ["fn ", "pub fn ", "pub(crate) fn ", "pub(super) fn "]
            .iter()
            .find_map(|p| trimmed.strip_prefix(p))
            .map(|rest| rest.split(['(', '<', ' ']).next().unwrap_or("").to_owned());
        match opens {
            Some(name) => out.push((format!("{}::{name}", line.file), vec![line])),
            None => match out.last_mut() {
                Some((_, lines)) if lines[0].file == line.file => lines.push(line),
                _ => {}
            },
        }
    }
    out
}

#[test]
fn a_function_holding_a_command_starts_its_child_only_through_the_fork_guard() {
    let mut unguarded = Vec::new();
    let mut held = 0;
    for (name, lines) in functions() {
        if name.starts_with("fork_guard.rs::") {
            continue;
        }
        if !lines
            .iter()
            .any(|l| MAKERS.iter().any(|m| l.text.contains(m)))
        {
            continue;
        }
        held += 1;
        for line in &lines {
            if STARTS.iter().any(|s| line.text.contains(s)) && !line.text.contains("fork_guard::") {
                unguarded.push(format!("{} in {name}: {}", line.site(), line.text.trim()));
            }
        }
    }
    assert!(
        held >= 5,
        "only {held} functions hold a command; the scan has stopped reaching them"
    );
    assert!(
        unguarded.is_empty(),
        "children started outside the fork guard:\n{}",
        unguarded.join("\n")
    );
}

#[test]
fn the_git_command_builder_starts_every_child_through_the_fork_guard() {
    let builders: Vec<SourceLine> = production_lines()
        .into_iter()
        .filter(|l| !l.file.starts_with("bin/") && l.text.contains("GitCommand::new()"))
        .collect();
    let sites: Vec<String> = builders.iter().map(SourceLine::site).collect();
    assert_eq!(builders.len(), 1, "{sites:?}");
    let body: Vec<SourceLine> = functions()
        .into_iter()
        .find(|(name, _)| name == "git.rs::git_command")
        .expect("git.rs has git_command")
        .1;
    assert!(
        body.iter().any(|l| l.text.contains("GitCommand::new()")),
        "{sites:?}"
    );
    assert!(
        body.iter()
            .any(|l| l.text.contains(".spawned_by(crate::fork_guard::spawn)")),
        "git_command hands its starts to the fork guard"
    );
}

/// The files of modules declared only for tests (`#[cfg(test)]` before a
/// `mod name;`), relative to `src/`, which the line scan reads as
/// production since the gate sits in the declaring file.
fn test_module_files() -> Vec<String> {
    let src = common::src_scan::src_dir();
    let mut out = Vec::new();
    let mut stack = vec![src.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let lines: Vec<&str> = text.lines().map(str::trim).collect();
            for pair in lines.windows(2) {
                if !pair[0].starts_with("#[cfg(test)]") {
                    continue;
                }
                let Some(name) = ["mod ", "pub(crate) mod ", "pub(super) mod ", "pub mod "]
                    .iter()
                    .find_map(|p| pair[1].strip_prefix(p))
                    .and_then(|rest| rest.strip_suffix(';'))
                else {
                    continue;
                };
                let stem = path.file_stem().unwrap().to_string_lossy();
                let base = match stem.as_ref() {
                    "lib" | "main" | "mod" => path.parent().unwrap().to_path_buf(),
                    _ => path.parent().unwrap().join(stem.as_ref()),
                };
                for candidate in [
                    base.join(format!("{name}.rs")),
                    base.join(name).join("mod.rs"),
                ] {
                    if let Ok(rel) = candidate.strip_prefix(&src) {
                        out.push(rel.to_string_lossy().replace('\\', "/"));
                    }
                }
            }
        }
    }
    out
}

/// A lock on a file is taken only through `liveness::LockedFile`, which lets
/// it go through the fork guard.
#[test]
fn every_file_lock_rwv_takes_is_taken_in_liveness() {
    const LOCKS: &[&str] = &[
        ".try_lock()",
        ".try_lock_shared()",
        ".lock_shared()",
        "LockFileEx",
        "LockFile(",
        "flock",
        "fs2::",
    ];
    let tests_only = test_module_files();
    let mut elsewhere = Vec::new();
    let mut in_liveness = 0;
    for line in production_lines()
        .into_iter()
        .filter(|l| !l.file.starts_with("bin/") && !tests_only.contains(&l.file))
    {
        if !LOCKS.iter().any(|lock| line.text.contains(lock)) {
            continue;
        }
        match line.file.as_str() {
            "liveness.rs" => in_liveness += 1,
            _ => elsewhere.push(format!("{}: {}", line.site(), line.text.trim())),
        }
    }
    assert!(
        in_liveness >= 2,
        "liveness takes no lock; the scan has stopped reaching it"
    );
    assert!(
        elsewhere.is_empty(),
        "file locks taken outside liveness::LockedFile:\n{}",
        elsewhere.join("\n")
    );
}
