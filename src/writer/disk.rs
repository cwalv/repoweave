//! What the writer does to files, each deed numbered.

use super::effects::Numbered;
use crate::durable_file::{self, ClaimError, ClaimFile, CreateNewError};
use crate::plan::{snapshot::note_at, Bytes};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

/// A file told from any other that may come to stand under its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FileSeen {
    pub(super) path: PathBuf,
    /// Without its device, whose number may be another after a restart.
    inode: Option<String>,
    /// When it was made, where the file system knows, since git writes into
    /// some of its locks later; else when it was last written.
    at_ns: Option<u64>,
}

impl FileSeen {
    pub(super) fn of(path: &Path) -> std::io::Result<Option<Self>> {
        let gone = |e: std::io::Error| match e.kind() {
            ErrorKind::NotFound => Ok(None),
            _ => Err(e),
        };
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(e) => return gone(e),
        };
        let inode = match crate::liveness::identity_at(path) {
            Ok(identity) => identity.map(|(_, inode)| inode.to_string()),
            Err(e) => return gone(e),
        };
        let at = meta.created().or_else(|_| meta.modified())?;
        let since = at.duration_since(std::time::UNIX_EPOCH).ok();
        Ok(Some(Self {
            path: path.to_path_buf(),
            inode,
            at_ns: since.and_then(|since| u64::try_from(since.as_nanos()).ok()),
        }))
    }

    /// Whether this very file still stands there. One that can't be told from
    /// another never does.
    pub(super) fn stands(&self) -> bool {
        self.inode.is_some()
            && self.at_ns.is_some()
            && Self::of(&self.path).is_ok_and(|now| now.as_ref() == Some(self))
    }
}

/// Where the new text of `at` waits for its place, by the entry it is of.
pub(super) fn aside(at: &Path, id: &str) -> PathBuf {
    let name = at.file_name().unwrap_or_default().to_string_lossy();
    at.with_file_name(format!(".{name}.rwv-{id}"))
}

/// Whether the store that stood at `at` is gone, and not only out of reach: the
/// folder that held it, or its clone, still stands and can be read. What
/// stands there and leads nowhere is an error of whoever asks it something.
pub(super) fn store_is_gone(at: &Path) -> std::io::Result<bool> {
    let missing = match at.symlink_metadata() {
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == ErrorKind::NotFound => e,
        Err(e) => return Err(e),
    };
    let clone = at
        .parent()
        .filter(|_| at.file_name() == Some(OsStr::new(".git")));
    let held_by = [at.parent(), clone.and_then(Path::parent)];
    for folder in held_by.into_iter().flatten() {
        match std::fs::read_dir(folder) {
            Ok(_) => return Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Err(missing)
}

/// Where a file stands at `at`, whoever can't read that can't read this either.
pub(super) fn lay_aside(
    _: &Numbered,
    aside: &Path,
    at: &Path,
    text: &Bytes,
) -> std::io::Result<()> {
    let stands = at.symlink_metadata().ok().filter(|meta| meta.is_file());
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    if stands.is_some() {
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    }
    let mut file = open.open(aside)?;
    if let Some(meta) = stands {
        file.set_permissions(meta.permissions())?;
    }
    file.write_all(&text.0)?;
    durable_file::sync_file(&file)
}

/// Put what waits at `aside` in the place of `from`, which must stand there.
/// Where nothing did, its name aside may stay.
pub(super) fn put(
    _: &Numbered,
    aside: &Path,
    at: &Path,
    from: Option<&Bytes>,
) -> Result<(), String> {
    still(at, from)?;
    if from.is_none() {
        return durable_file::put_where_nothing_stands(aside, at).map_err(|e| said(&e));
    }
    std::fs::rename(aside, at)
        .and_then(|()| sync_folder_of(at))
        .map_err(|e| format!("{e:#}"))
}

pub(super) fn said(e: &CreateNewError) -> String {
    match e {
        CreateNewError::AlreadyExists => "something came to stand there".to_owned(),
        CreateNewError::Io(e) => format!("{e:#}"),
        CreateNewError::NoExclusivePublish(e) => format!("{e:#}"),
    }
}

pub(super) fn take_away(_: &Numbered, at: &Path, from: &Bytes) -> Result<(), String> {
    still(at, Some(from))?;
    std::fs::remove_file(at)
        .and_then(|()| sync_folder_of(at))
        .map_err(|e| format!("{e:#}"))
}

fn still(at: &Path, from: Option<&Bytes>) -> Result<(), String> {
    match note_at(at)?.as_ref() == from {
        true => Ok(()),
        false => Err("it was changed in between".to_owned()),
    }
}

#[cfg(unix)]
fn sync_folder_of(at: &Path) -> std::io::Result<()> {
    let folder = std::fs::File::open(at.parent().unwrap_or(Path::new(".")))?;
    durable_file::sync_file(&folder)
}

#[cfg(not(unix))]
fn sync_folder_of(_: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Remove a file of the writer's own.
pub(super) fn clear(_: &Numbered, file: &Path) -> std::io::Result<()> {
    durable_file::remove_named(file)
}

pub(super) fn make_folder(_: &Numbered, folder: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)
}

/// Remove what killed runs staged in `folder` for their entries, whose names
/// don't come again.
pub(super) fn sweep(_: &Numbered, folder: &Path) {
    durable_file::sweep_temps_of(folder, "");
}

pub(super) fn publish(_: &Numbered, file: &Path, text: &[u8]) -> Result<(), CreateNewError> {
    durable_file::create_new(file, text)
}

pub(super) fn publish_again(_: &Numbered, file: &Path, text: &[u8]) -> anyhow::Result<()> {
    durable_file::replace(file, text)
}

pub(super) fn claim(_: &Numbered, file: &Path) -> Result<ClaimFile, ClaimError> {
    durable_file::claim(file)
}

pub(super) fn release(_: &Numbered, claim: ClaimFile) -> std::io::Result<()> {
    claim.release()
}
