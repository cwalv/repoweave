use std::path::Path;
use std::process::Command;

/// `git describe --tags --always --dirty` of the repository rooted at
/// `package_dir`, or `None` where `package_dir` is not that repository's top:
/// a source archive unpacked inside some other checkout would otherwise be
/// described as that checkout.
pub fn describe(package_dir: &Path) -> Option<String> {
    let top = git(package_dir, &["rev-parse", "--show-toplevel"])?;
    if std::fs::canonicalize(top).ok()? != std::fs::canonicalize(package_dir).ok()? {
        return None;
    }
    git(package_dir, &["describe", "--tags", "--always", "--dirty"])
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}
