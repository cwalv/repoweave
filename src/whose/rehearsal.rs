//! The folder in which an integration is asked what it makes of a project's files,
//! so that the files themselves stay as they are.

use crate::path_spelling::native_relative;
use anyhow::Context;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use tempfile::TempDir;

/// One folder for question after question, made at the first.
#[derive(Default)]
pub(crate) struct Rehearsal(Mutex<Option<TempDir>>);

/// The folder while it's asked about, which is nobody else's until this goes.
pub(super) struct Held<'r> {
    folder: Option<TempDir>,
    of: &'r Rehearsal,
}

impl Rehearsal {
    /// A folder that holds `texts` and nothing else.
    pub(super) fn holding<'t>(
        &self,
        texts: impl IntoIterator<Item = (impl AsRef<str>, Option<&'t [u8]>)>,
    ) -> anyhow::Result<Held<'_>> {
        let texts = texts.into_iter().filter_map(|(path, text)| {
            let path = native_relative(path.as_ref()).to_path_buf();
            Some((path, text?))
        });
        let texts: BTreeMap<PathBuf, &[u8]> = texts.collect();
        let known = self.spare().take();
        let known = known.filter(|known| leaves_alone(known.path(), &texts).is_ok_and(|it| it));
        let folder = match known {
            Some(known) => known,
            None => crate::path_spelling::resolve(&std::env::temp_dir())
                .and_then(TempDir::new_in)
                .context("failed to make a temporary folder")?,
        };
        for (path, text) in texts {
            let full = folder.path().join(path);
            let above = full.parent().unwrap_or(folder.path());
            std::fs::create_dir_all(above)
                .and_then(|()| std::fs::write(&full, text))
                .with_context(|| format!("failed to write {}", full.display()))?;
        }
        Ok(Held {
            folder: Some(folder),
            of: self,
        })
    }

    fn spare(&self) -> MutexGuard<'_, Option<TempDir>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Held<'_> {
    pub(super) fn path(&self) -> &Path {
        let folder = self.folder.as_ref();
        folder.expect("it's held until it's dropped").path()
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        *self.of.spare() = self.folder.take();
    }
}

/// Take each file out of `folder` that isn't one of `texts`; `false` where there is
/// more than files.
fn leaves_alone(folder: &Path, texts: &BTreeMap<PathBuf, &[u8]>) -> std::io::Result<bool> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            return Ok(false);
        }
        if !texts.contains_key(Path::new(&entry.file_name())) {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn holds(held: &Held<'_>) -> Vec<(String, String)> {
        let all = std::fs::read_dir(held.path()).unwrap().map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            let is_file = entry.file_type().unwrap().is_file();
            let text = is_file.then(|| std::fs::read_to_string(entry.path()).unwrap());
            (name, text.unwrap_or_default())
        });
        let mut all = Vec::from_iter(all);
        all.sort();
        all
    }

    fn told(all: &[(&str, &str)]) -> Vec<(String, String)> {
        let all = all.iter();
        all.map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
            .collect()
    }

    #[test]
    fn one_folder_holds_what_each_question_is_about_and_nothing_of_the_last() {
        let rehearsal = Rehearsal::default();
        let first = rehearsal
            .holding([("a", Some(&b"longer"[..])), ("b", Some(b"b")), ("c", None)])
            .unwrap();
        let at = first.path().to_path_buf();
        assert_eq!(holds(&first), told(&[("a", "longer"), ("b", "b")]));
        std::fs::write(at.join("made"), "by an integration").unwrap();
        drop(first);

        let second = rehearsal.holding([("a", Some(&b"a"[..]))]).unwrap();
        assert_eq!(second.path(), at);
        assert_eq!(holds(&second), told(&[("a", "a")]));
        std::fs::create_dir(at.join("below")).unwrap();
        drop(second);

        let third = rehearsal.holding([("d/e", Some(&b"e"[..]))]).unwrap();
        assert_eq!(holds(&third), told(&[("d", "")]));
        assert!(!at.exists());
        let at = third.path().to_path_buf();
        drop(third);
        drop(rehearsal);
        assert!(!at.exists());
    }

    #[test]
    fn who_asks_while_it_is_held_gets_another() {
        let rehearsal = Rehearsal::default();
        let first = rehearsal.holding([("a", Some(&b"a"[..]))]).unwrap();
        let other = rehearsal.holding([("b", Some(&b"b"[..]))]).unwrap();
        assert_ne!(first.path(), other.path());
        assert_eq!(holds(&first), told(&[("a", "a")]));
        assert_eq!(holds(&other), told(&[("b", "b")]));
    }
}
