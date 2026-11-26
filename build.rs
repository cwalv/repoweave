use std::path::PathBuf;
use std::process::Command;

#[path = "build_describe.rs"]
mod build_describe;

fn main() {
    let package_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    if let Some(describe) = build_describe::describe(&package_dir) {
        println!("cargo:rustc-env=RWV_GIT_DESCRIBE={describe}");
    }
    // A worktree checkout's `.git` is a file pointing at the real git dir
    // elsewhere, so HEAD and refs must be resolved through git rather than
    // assumed at a path relative to the crate root.
    for path in ["HEAD", "refs"] {
        if let Some(resolved) = git_path(path) {
            println!("cargo:rerun-if-changed={}", resolved.display());
        }
    }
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
