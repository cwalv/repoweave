//! That a command wrote nothing under a directory.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Every file under `dir`, the store's among them, by its content.
pub fn everything(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(at) = dirs.pop() {
        for entry in std::fs::read_dir(&at).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => dirs.push(path),
                false => {
                    let content = std::fs::read(&path).unwrap();
                    found.insert(path, content);
                }
            }
        }
    }
    found
}

pub fn assert_unchanged(before: &BTreeMap<PathBuf, Vec<u8>>, dir: &Path, said: &str) {
    assert_same(before, &everything(dir), said);
}

pub fn assert_same(
    before: &BTreeMap<PathBuf, Vec<u8>>,
    after: &BTreeMap<PathBuf, Vec<u8>>,
    said: &str,
) {
    let changed: Vec<&PathBuf> = before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .collect();
    assert!(changed.is_empty(), "written: {changed:?}\n{said}");
}
