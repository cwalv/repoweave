//! What git leaves to its index where it is told not to ask the disk. With
//! `core.fileMode` false the executable bit there says nothing, and git still
//! writes a commit's. With `core.symlinks` false a link stands as a file that
//! holds its target.

use gix::index::entry::Mode;
use std::fs::Metadata;
use std::path::Path;

/// Whether the disk is not asked for a file's bit.
pub(in crate::jj) fn are_ignored(repo: &gix::Repository) -> bool {
    repo.config_snapshot().boolean("core.fileMode") == Some(false)
}

pub(in crate::jj) fn links_are_files(repo: &gix::Repository) -> bool {
    repo.config_snapshot().boolean("core.symlinks") == Some(false)
}

/// Whether the file `meta` is of has the bit `wanted`, on a disk that keeps
/// one.
#[cfg(unix)]
pub(in crate::jj) fn is_as(meta: &Metadata, wanted: bool) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    (meta.permissions().mode() & 0o111 != 0) == wanted
}

#[cfg(not(unix))]
pub(in crate::jj) fn is_as(_: &Metadata, _: bool) -> bool {
    true
}

/// Whether git, whose reading of a file's stat data `meta` is, finds it a file
/// with the executable bit as `wanted`.
pub(in crate::jj) fn is_file_as(meta: &gix::index::fs::Metadata, wanted: bool) -> bool {
    meta.is_file() && (cfg!(not(unix)) || meta.is_executable() == wanted)
}

/// The bit of the file `meta` is of, where the disk is asked for it.
#[cfg(unix)]
pub(in crate::jj) fn on_disk(repo: &gix::Repository, meta: &Metadata) -> Option<bool> {
    (!are_ignored(repo)).then(|| is_as(meta, true))
}

#[cfg(not(unix))]
pub(in crate::jj) fn on_disk(_: &gix::Repository, _: &Metadata) -> Option<bool> {
    None
}

/// The mode git gives a file whose index entry holds `held`.
pub(in crate::jj) fn of_file(repo: &gix::Repository, meta: &Metadata, held: Option<Mode>) -> Mode {
    if held == Some(Mode::SYMLINK) && links_are_files(repo) {
        return Mode::SYMLINK;
    }
    match on_disk(repo, meta).unwrap_or(held == Some(Mode::FILE_EXECUTABLE)) {
        true => Mode::FILE_EXECUTABLE,
        false => Mode::FILE,
    }
}

/// Give the file at `at` the bit a commit has for it. A disk that keeps none
/// may refuse, which matters only where git asks it.
#[cfg(unix)]
pub(in crate::jj) fn set(repo: &gix::Repository, at: &Path, wanted: bool) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let held = std::fs::metadata(at)?.permissions().mode();
    let mode = match wanted {
        true => held | (held & 0o444) >> 2,
        false => held & !0o111,
    };
    if mode == held {
        return Ok(());
    }
    let set = std::fs::set_permissions(at, std::fs::Permissions::from_mode(mode));
    match are_ignored(repo) {
        true => Ok(()),
        false => set,
    }
}

#[cfg(not(unix))]
pub(in crate::jj) fn set(_: &gix::Repository, _: &Path, _: bool) -> std::io::Result<()> {
    Ok(())
}
