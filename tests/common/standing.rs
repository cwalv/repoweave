//! What stands under a directory, before a command and after it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What stands under a directory: each file, link and directory by its path,
/// with its mode and its bytes or where it leads.
pub type Standing = BTreeMap<PathBuf, (u32, Vec<u8>)>;

/// [`Standing`] of `dir`, but for what a reading writes there anew.
pub fn standing(dir: &Path) -> Standing {
    use std::os::unix::fs::PermissionsExt;
    let mut found = BTreeMap::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(at) = dirs.pop() {
        for entry in std::fs::read_dir(&at).unwrap() {
            let path = entry.unwrap().path();
            let written_by_a_reading = [
                "index",
                "rwv-workspace-state",
                "rwv-store.lock",
                "git_import_export.lock",
            ];
            if written_by_a_reading.iter().any(|name| path.ends_with(name)) {
                continue;
            }
            let meta = path.symlink_metadata().unwrap();
            let bytes = if meta.is_symlink() {
                let to = std::fs::read_link(&path).unwrap();
                to.to_string_lossy().into_owned().into_bytes()
            } else if meta.is_dir() {
                dirs.push(path.clone());
                Vec::new()
            } else {
                std::fs::read(&path).unwrap()
            };
            found.insert(path, (meta.permissions().mode(), bytes));
        }
    }
    found
}

/// The paths at which two readings of [`standing`] differ.
pub fn changed<'a>(before: &'a Standing, after: &'a Standing) -> Vec<&'a PathBuf> {
    let all: std::collections::BTreeSet<_> = before.keys().chain(after.keys()).collect();
    let differ = |path: &&PathBuf| before.get(*path) != after.get(*path);
    all.into_iter().filter(differ).collect()
}
