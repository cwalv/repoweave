use std::path::PathBuf;
use std::process::Command;

#[path = "build_describe.rs"]
mod build_describe;

/// Unset means on, so a build that reads no config file setting it, `cargo
/// install --git` included, names its commit. Off watches nothing in git: a
/// build script that reruns rebuilds every target of the package, the library
/// and each test included, even when its output is unchanged.
const SWITCH: &str = "RWV_DESCRIBE";

fn main() {
    println!("cargo:rerun-if-env-changed={SWITCH}");
    println!("cargo::rustc-check-cfg=cfg(rwv_describe_off)");
    match std::env::var(SWITCH).as_deref() {
        Err(std::env::VarError::NotPresent) | Ok("on") => describe_the_checkout(),
        Ok("off") => println!("cargo:rustc-cfg=rwv_describe_off"),
        Ok(other) => panic!("{SWITCH} is {other:?}; it must be \"on\" or \"off\""),
        Err(std::env::VarError::NotUnicode(other)) => {
            panic!("{SWITCH} is {other:?}; it must be \"on\" or \"off\"")
        }
    }
}

fn describe_the_checkout() {
    let package_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    if let Some(describe) = build_describe::describe(&package_dir) {
        println!("cargo:rustc-env=RWV_GIT_DESCRIBE={describe}");
    }
    for path in describe_inputs() {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

/// Only paths that exist: cargo treats a missing `rerun-if-changed` path as
/// permanently dirty. In a linked worktree `HEAD` and `logs/HEAD` are the
/// worktree's own, while the branch ref, `packed-refs` and `refs/tags` live in
/// the common dir; watching `refs` as a whole would rebuild every worktree
/// when any sibling moves a branch.
fn describe_inputs() -> Vec<PathBuf> {
    let mut names = vec!["HEAD".to_string(), "logs/HEAD".to_string()];
    if let Some(branch) = git_output(&["symbolic-ref", "-q", "HEAD"]) {
        names.push(branch);
    }
    names.push("packed-refs".to_string());
    names.push("refs/tags".to_string());
    names
        .iter()
        .filter_map(|name| git_path(name))
        .filter(|path| path.exists())
        .collect()
}

fn git_output(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn git_path(path: &str) -> Option<PathBuf> {
    let output = Command::new("git")
        .args(["rev-parse", "--git-path", path])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| PathBuf::from(String::from_utf8_lossy(&output.stdout).trim().to_string()))
}
