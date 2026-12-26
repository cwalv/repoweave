//! Removing a tree by moving it into a trash directory beside it first, so a
//! kill during the delete leaves it gone from its path rather than half there.
//! The trash sits in the tree's own parent directory, so the move never
//! crosses a filesystem.

use std::path::{Path, PathBuf};

/// The directory, in the parent of each tree removed, holding trees moved out
/// of their paths and not yet deleted.
pub const TRASH_DIR: &str = ".rwv-trash";

/// Where, in each slot of a trash, the path the tree was moved from is written
/// before the move, and the tree itself.
const FROM: &str = "from";
const TREE: &str = "tree";

/// The trash beside `tree`. A link of its name is somebody's, and no trash.
pub fn beside(tree: &Path) -> Option<PathBuf> {
    tree.parent()
        .map(|parent| parent.join(TRASH_DIR))
        .filter(|trash| !trash.is_symlink())
}

/// Remove `tree`: move it into the trash beside it, then delete it there,
/// emptying what earlier removals left in that trash first. Where the trash
/// cannot be made (a parent that cannot be written to), `tree` is deleted
/// where it stands, and that is said.
pub fn move_out_and_delete(tree: &Path) -> std::io::Result<()> {
    if tree.symlink_metadata().is_err() {
        return Ok(());
    }
    let Some(trash) = beside(tree) else {
        return crate::workweave::remove_tree_outlasting_child_handles(tree);
    };
    empty(&trash)?;
    let slot = trash.join(slot_name(tree));
    let made = std::fs::create_dir_all(&slot)
        .and_then(|()| std::fs::write(slot.join(FROM), tree.to_string_lossy().as_bytes()));
    if let Err(e) = made {
        let _ = std::fs::remove_dir(&slot);
        let _ = empty(&trash);
        eprintln!(
            "rwv: {} could not be made ({e:#}), so {} is deleted where it stands; a kill \
             during that delete leaves part of it there",
            trash.display(),
            tree.display()
        );
        return crate::workweave::remove_tree_outlasting_child_handles(tree);
    }
    std::fs::rename(tree, slot.join(TREE))?;
    crate::test_pause::point("tree-trashed");
    empty(&trash)?;
    Ok(())
}

/// Empty the directory `dir` while keeping its path: move its entries, all
/// but those named in `last`, into the trash beside it and delete them there.
/// The caller removes `dir` itself, with `last`, once nothing else needs it.
/// A shell standing in `dir` can still step out of it by a relative path, as
/// it can after an in-place delete, and a kill leaves `dir` holding `last`,
/// which tells a rerun what it was.
pub fn move_entries_out(dir: &Path, last: &[&str]) -> std::io::Result<()> {
    if dir.symlink_metadata().is_err() {
        return Ok(());
    }
    let keeps = |name: &std::ffi::OsStr| last.iter().any(|kept| name == std::ffi::OsStr::new(kept));
    let Some(trash) = beside(dir) else {
        return delete_entries_in_place(dir, &keeps);
    };
    empty(&trash)?;
    let slot = trash.join(slot_name(dir));
    let made = std::fs::create_dir_all(slot.join(TREE))
        .and_then(|()| std::fs::write(slot.join(FROM), dir.to_string_lossy().as_bytes()));
    if let Err(e) = made {
        let _ = empty(&trash);
        eprintln!(
            "rwv: {} could not be made ({e:#}), so what {} holds is deleted where it stands; a \
             kill during that delete leaves part of it there",
            trash.display(),
            dir.display()
        );
        return delete_entries_in_place(dir, &keeps);
    }
    for entry in std::fs::read_dir(dir)?.flatten() {
        let name = entry.file_name();
        if keeps(&name) {
            continue;
        }
        std::fs::rename(entry.path(), slot.join(TREE).join(&name))?;
    }
    crate::test_pause::point("tree-trashed");
    empty(&trash)?;
    Ok(())
}

fn delete_entries_in_place(
    dir: &Path,
    keeps: &dyn Fn(&std::ffi::OsStr) -> bool,
) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)?.flatten() {
        if !keeps(&entry.file_name()) {
            delete(&entry.path())?;
        }
    }
    Ok(())
}

/// Whether `at`, in a trash, is a slot as a removal names and fills one. A
/// kill during the delete of one may have left [`TREE`] alone; one that is
/// empty may be another run's, about to write into it.
fn is_slot(at: &Path) -> bool {
    let is_number = |part: Option<&str>| {
        part.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let name = at.file_name().unwrap_or_default().to_string_lossy();
    let mut parts = name.rsplitn(3, '-');
    let is_named = is_number(parts.next()) && is_number(parts.next()) && parts.next().is_some();
    is_named
        && !at.is_symlink()
        && std::fs::read_dir(at).is_ok_and(|entries| {
            let names: Vec<_> = entries.flatten().map(|entry| entry.file_name()).collect();
            !names.is_empty() && names.iter().all(|name| name == FROM || name == TREE)
        })
}

/// What stands in `trash`: the slots of removals, and all else, which
/// somebody put there.
fn slots_and_others(trash: &Path) -> std::io::Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let entries = std::fs::read_dir(trash)?;
    Ok(entries
        .flatten()
        .map(|entry| entry.path())
        .partition(|at| is_slot(at)))
}

/// The trees a killed removal left in `trash`, each by the path it was moved
/// from where that was written.
pub fn abandoned_in(trash: &Path) -> Vec<PathBuf> {
    if trash.is_symlink() {
        return Vec::new();
    }
    let Ok((slots, _)) = slots_and_others(trash) else {
        return Vec::new();
    };
    let mut trees: Vec<PathBuf> = slots
        .into_iter()
        .map(|slot| {
            std::fs::read_to_string(slot.join(FROM))
                .map(PathBuf::from)
                .unwrap_or(slot)
        })
        .collect();
    trees.sort();
    trees
}

/// Whether `dir` is a trash that holds nothing but what removals moved out of
/// the directory it is in.
pub fn is_left_by_removals(dir: &Path) -> bool {
    let is_named = dir.file_name().is_some_and(|name| name == TRASH_DIR);
    is_named
        && !dir.is_symlink()
        && slots_and_others(dir).is_ok_and(|(_, others)| {
            let is_empty = |at: &PathBuf| {
                std::fs::read_dir(at).is_ok_and(|mut entries| entries.next().is_none())
            };
            others.iter().all(is_empty)
        })
}

/// Whether the trash beside `path` holds the tree a removal moved out of it
/// and was cut short before deleting.
pub fn holds_from(path: &Path) -> bool {
    beside(path).is_some_and(|trash| abandoned_in(&trash).iter().any(|from| from == path))
}

/// Every trash that holds something: beside the member checkouts of each of
/// `roots`, and in each directory the `workweaves` among them are made in.
pub fn abandoned(roots: Vec<PathBuf>, workweaves: &[PathBuf]) -> Vec<(PathBuf, Vec<PathBuf>)> {
    let mut roots = roots;
    let mut places: Vec<PathBuf> = Vec::new();
    for dir in workweaves {
        places.extend(dir.parent().map(Path::to_path_buf));
        roots.push(dir.clone());
    }
    for root in roots {
        places.push(root.clone());
        for segment in undotted_dirs(&root) {
            places.extend(undotted_dirs(&segment));
        }
    }
    places.sort();
    places.dedup();
    places
        .into_iter()
        .map(|place| place.join(TRASH_DIR))
        .filter_map(|trash| {
            let trees = abandoned_in(&trash);
            (!trees.is_empty()).then_some((trash, trees))
        })
        .collect()
}

/// Delete every tree that removals left in `trash`, and `trash` itself where
/// it held nothing else; the number of trees deleted.
pub fn empty(trash: &Path) -> std::io::Result<usize> {
    let Ok((slots, _)) = slots_and_others(trash) else {
        return Ok(0);
    };
    for slot in &slots {
        delete(&slot.join(TREE))?;
        delete(slot)?;
    }
    let _ = std::fs::remove_dir(trash);
    Ok(slots.len())
}

fn undotted_dirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| {
            !entry.file_name().to_string_lossy().starts_with('.')
                && entry.file_type().is_ok_and(|kind| kind.is_dir())
        })
        .map(|entry| entry.path())
        .collect()
}

/// Delete `tree`, a part of it another run is deleting at the same time
/// included: what is in a trash is gone either way.
fn delete(tree: &Path) -> std::io::Result<()> {
    let removed = if tree.is_dir() && !tree.is_symlink() {
        crate::workweave::remove_tree_outlasting_child_handles(tree)
    } else {
        std::fs::remove_file(tree)
    };
    match removed {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn slot_name(tree: &Path) -> String {
    let base = tree
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tree".to_owned());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("{base}-{}-{nanos}", std::process::id())
}
