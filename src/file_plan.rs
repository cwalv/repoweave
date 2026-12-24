//! Files as they are to stand, worked out before any of them is written.

use crate::integrations::merge::holds_text;
use anyhow::Context;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// What stands at `path`, and what is to stand there. `None` is no file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: PathBuf,
    pub old: Option<Vec<u8>>,
    pub new: Option<Vec<u8>>,
}

/// A directory to make, or to remove once the files are written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderChange {
    pub path: PathBuf,
    pub stands: bool,
}

/// The files of the disk with changes laid over them: a read answers with the
/// change where there is one, and nothing reaches the disk before
/// [`Self::write`].
#[derive(Debug, Default)]
pub struct Draft {
    given: BTreeMap<PathBuf, Vec<u8>>,
    files: Vec<FileChange>,
    folders: BTreeMap<PathBuf, Folder>,
}

#[derive(Debug)]
struct Folder {
    stood: bool,
    stands: bool,
}

impl Draft {
    /// Read `path` as holding `bytes`, which somebody else writes there: a
    /// member's file at the commit it is to stand at. It is no change of this
    /// draft's.
    pub fn given(&mut self, path: PathBuf, bytes: Vec<u8>) {
        self.given.insert(path, bytes);
    }

    pub(crate) fn given_files(&self) -> impl Iterator<Item = (&Path, &[u8])> {
        self.given
            .iter()
            .map(|(path, bytes)| (path.as_path(), bytes.as_slice()))
    }

    fn drafted(&self, path: &Path) -> Option<&FileChange> {
        self.files.iter().find(|file| file.path == path)
    }

    pub(crate) fn exists(&self, path: &Path) -> bool {
        match self.drafted(path) {
            Some(file) => file.new.is_some(),
            None => self.given.contains_key(path) || path.exists(),
        }
    }

    pub(crate) fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        match self.drafted(path) {
            Some(file) => file.new.clone().ok_or(io::ErrorKind::NotFound.into()),
            None => match self.given.get(path) {
                Some(bytes) => Ok(bytes.clone()),
                None => std::fs::read(path),
            },
        }
    }

    pub(crate) fn read_to_string(&self, path: &Path) -> io::Result<String> {
        if self.drafted(path).is_none() && !self.given.contains_key(path) {
            return std::fs::read_to_string(path);
        }
        String::from_utf8(self.read(path)?)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Have `path` hold `text`, unless it does already in some line-ending
    /// spelling.
    pub(crate) fn put_text(&mut self, path: &Path, text: &str) -> anyhow::Result<()> {
        if self.read(path).is_ok_and(|held| holds_text(&held, text)) {
            return Ok(());
        }
        self.put(path, text.as_bytes().to_vec())
    }

    /// Have `path` hold `new`, or no file.
    pub(crate) fn put(&mut self, path: &Path, bytes: Vec<u8>) -> anyhow::Result<()> {
        self.set(path, Some(bytes))
    }

    pub(crate) fn remove_file(&mut self, path: &Path) -> anyhow::Result<()> {
        self.set(path, None)
    }

    fn set(&mut self, path: &Path, new: Option<Vec<u8>>) -> anyhow::Result<()> {
        if let Some(file) = self.files.iter_mut().find(|file| file.path == path) {
            file.new = new;
            return Ok(());
        }
        let old = match std::fs::read(path) {
            Ok(held) => Some(held),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let path = path.to_path_buf();
        self.files.push(FileChange { path, old, new });
        Ok(())
    }

    pub(crate) fn make_folder(&mut self, path: &Path) {
        let stood = path.is_dir();
        let made = Folder {
            stood,
            stands: true,
        };
        self.folders
            .entry(path.to_path_buf())
            .or_insert(made)
            .stands = true;
    }

    /// Have the directory at `path` gone where nothing is to stand in it.
    pub(crate) fn remove_empty_folder(&mut self, path: &Path) {
        #[expect(
            clippy::disallowed_methods,
            reason = "every path of a plan is a join onto one root, so the prefix is lexical by construction"
        )]
        let is_within = |file: &FileChange| file.path.starts_with(path);
        let mut drafted = self.files.iter().filter(|file| file.new.is_some());
        if drafted.any(is_within) || path.is_symlink() {
            return;
        }
        let Ok(mut entries) = std::fs::read_dir(path) else {
            self.folders.remove(path);
            return;
        };
        let goes = |path: PathBuf| self.drafted(&path).is_some_and(|file| file.new.is_none());
        if entries.all(|entry| entry.is_ok_and(|entry| goes(entry.path()))) {
            let gone = Folder {
                stood: true,
                stands: false,
            };
            self.folders.insert(path.to_path_buf(), gone);
        }
    }

    /// Every file this changes, in the order it was first drafted.
    pub fn changes(&self) -> Vec<FileChange> {
        let changed = self.files.iter().filter(|file| file.old != file.new);
        changed.cloned().collect()
    }

    pub fn folders(&self) -> Vec<FolderChange> {
        let changed = self.folders.iter().filter(|(_, f)| f.stood != f.stands);
        let change = |(path, folder): (&PathBuf, &Folder)| FolderChange {
            path: path.clone(),
            stands: folder.stands,
        };
        changed.map(change).collect()
    }

    pub(crate) fn write(&self) -> anyhow::Result<()> {
        let (made, emptied): (Vec<_>, Vec<_>) = self.folders().into_iter().partition(|f| f.stands);
        for folder in made {
            std::fs::create_dir_all(&folder.path)
                .with_context(|| format!("creating {}", folder.path.display()))?;
        }
        for FileChange { path, new, .. } in self.changes() {
            match new {
                Some(bytes) => std::fs::write(&path, bytes)
                    .with_context(|| format!("writing {}", path.display()))?,
                None => std::fs::remove_file(&path)
                    .with_context(|| format!("removing {}", path.display()))?,
            }
        }
        for folder in emptied {
            let _ = std::fs::remove_dir(&folder.path);
        }
        Ok(())
    }
}
