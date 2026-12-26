//! What the tests of the readers do to a disk, and see of it.

use crate::git::git_command_in_test;
use crate::vcs::CommitId;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(super) fn try_git(dir: &Path, args: &[&str]) -> std::process::Output {
    git_command_in_test()
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

pub(super) fn git(dir: &Path, args: &[&str]) -> String {
    let out = try_git(dir, args);
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

pub(super) fn write(dir: &Path, path: &str, text: &str) {
    let at = dir.join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, text).unwrap();
}

pub(super) fn commit(dir: &Path, path: &str, text: &str) -> CommitId {
    write(dir, path, text);
    git(dir, &["add", "-f", path]);
    git(dir, &["commit", "-q", "-m", text]);
    CommitId::parse(&git(dir, &["rev-parse", "HEAD"])).unwrap()
}

/// Every file and folder below `root` with its bytes, its mode and when it
/// was last written.
pub(super) fn everything_below(root: &Path) -> BTreeMap<PathBuf, String> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let meta = path.symlink_metadata().unwrap();
            let content = match () {
                _ if meta.is_symlink() => format!("{:?}", std::fs::read_link(&path).unwrap()),
                _ if meta.is_dir() => String::new(),
                _ => format!("{:?}", std::fs::read(&path).unwrap()),
            };
            if meta.is_dir() {
                folders.push(path.clone());
            }
            let (mode, written) = (meta.permissions(), meta.modified().unwrap());
            found.insert(path, format!("{content} {mode:?} {written:?}"));
        }
    }
    found
}

/// A folder or file nobody may open while this stands.
#[cfg(unix)]
pub(super) struct Closed(PathBuf, std::fs::Permissions);

#[cfg(unix)]
impl Closed {
    pub(super) fn new(path: PathBuf) -> Self {
        use std::os::unix::fs::PermissionsExt;
        assert!(!nix::unistd::geteuid().is_root(), "root opens every folder");
        let before = path.metadata().unwrap().permissions();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        Self(path, before)
    }
}

#[cfg(unix)]
impl Drop for Closed {
    fn drop(&mut self) {
        std::fs::set_permissions(&self.0, self.1.clone()).unwrap();
    }
}
