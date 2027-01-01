//! A fixture's folder copied aside, and put back as it stood.

use std::path::{Path, PathBuf};

/// A folder as it stood, which is put back where it was: git has absolute paths in a
/// weave, so a copy of one is of no use elsewhere. Nor is a copy of one in which a run
/// of the writer was cut short: that knows what it moved by the folder itself, and not by
/// its name.
pub struct AsItStood {
    root: PathBuf,
    aside: tempfile::TempDir,
}

impl AsItStood {
    pub fn of(root: &Path) -> Self {
        let aside = crate::common::tempdir().unwrap();
        let root = root.to_path_buf();
        copy_tree(&root, &aside.path().join("copy"));
        Self { root, aside }
    }

    pub fn put_back(&self) {
        writable(&self.root);
        std::fs::remove_dir_all(&self.root).expect("the folder is cleared to be put back");
        copy_tree(&self.aside.path().join("copy"), &self.root);
    }
}

/// Make every directory under `dir` writable by its owner, so a directory a
/// step left read-only does not stop its tree being removed.
fn writable(dir: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return;
    };
    if !meta.is_dir() {
        return;
    }
    let mut permissions = meta.permissions();
    if permissions.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        let _ = std::fs::set_permissions(dir, permissions);
    }
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        writable(&entry.path());
    }
}

/// Copy the tree at `from` to `to`: files with their permissions and
/// modification times, links as links, each directory's permissions set once
/// it is filled.
fn copy_tree(from: &Path, to: &Path) {
    let meta = std::fs::symlink_metadata(from).expect("a path the tree lists");
    let kind = meta.file_type();
    if kind.is_symlink() {
        let target = std::fs::read_link(from).expect("a link reads");
        let points_at = repoweave::symlink::LinkTarget::on_disk(from);
        repoweave::symlink::create(&target, to, points_at).expect("the link is made again");
    } else if kind.is_dir() {
        std::fs::create_dir(to).expect("the directory is made again");
        for entry in std::fs::read_dir(from).expect("the directory lists") {
            let entry = entry.expect("an entry reads");
            copy_tree(&entry.path(), &to.join(entry.file_name()));
        }
        std::fs::set_permissions(to, meta.permissions()).expect("the directory's permissions");
    } else {
        std::fs::copy(from, to).expect("the file is copied");
        if let Ok(modified) = meta.modified() {
            let file = std::fs::OpenOptions::new().write(true).open(to);
            // Unix has the owner set the time of a file that nobody may write.
            if let Ok(file) = file.or_else(|_| std::fs::File::open(to)) {
                let _ = file.set_modified(modified);
            }
        }
    }
}
