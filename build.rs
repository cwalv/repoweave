use std::path::PathBuf;
use std::process::Command;

#[path = "build_describe.rs"]
mod build_describe;

fn main() {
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
