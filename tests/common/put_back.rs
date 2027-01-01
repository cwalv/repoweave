//! A fixture's folder copied aside, and put back as it stood.

use std::path::Path;

/// Puts the tree that was copied to `copy` back at `root`, where it was.
pub fn put_back(copy: &Path, root: &Path) {
    writable(root);
    std::fs::remove_dir_all(root).expect("the tree is cleared to be put back");
    copy_tree(copy, root);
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
pub fn copy_tree(from: &Path, to: &Path) {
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
