//! The settings in one file, by `git config --file`: it follows no include,
//! and takes in nothing that git is told another way.

use super::argv::GitArg;
use super::GitVcs;
use crate::plan::Bytes;
use crate::vcs::{ConfigFile, VcsError};
use crate::writer::effects::Numbered;
use std::collections::BTreeSet;
use std::path::Path;

pub fn config_file() -> &'static dyn ConfigFile {
    &GitVcs
}

/// The keys set for one checkout alone, whose own part of the store is `private_dir`,
/// but for those git writes there itself.
pub(crate) fn own_config_of(private_dir: &Path) -> Result<BTreeSet<String>, VcsError> {
    let mut own = every_key(&private_dir.join("config.worktree"))?;
    let is_gits = |key: &String| {
        key.starts_with("core.sparsecheckout")
            || ["core.bare", "core.worktree", "index.sparse"].contains(&key.as_str())
    };
    own.retain(|key| !is_gits(key));
    Ok(own)
}

fn every_key(file: &Path) -> Result<BTreeSet<String>, VcsError> {
    if !file.exists() {
        return Ok(BTreeSet::new());
    }
    let (folder, name) = beside(file)?;
    let args = ["config", "--file", &name, "-z", "--name-only", "--list"];
    let listed = GitVcs::run(args, folder)?;
    Ok(listed.split_terminator('\0').map(str::to_owned).collect())
}

impl ConfigFile for GitVcs {
    fn values(&self, file: &Path, key: &str) -> Result<Vec<Bytes>, VcsError> {
        if !file.exists() {
            return Ok(Vec::new());
        }
        let (folder, name) = beside(file)?;
        let listed = Self::run(["config", "--file", &name, "-z", "--list"], folder)?;
        let mut values = Vec::new();
        for setting in listed.split_terminator('\0') {
            match setting.split_once('\n') {
                Some((of, value)) if of == key => values.push(Bytes(value.into())),
                None if setting == key => {
                    let why = format!("{key} stands there without a value");
                    return Err(VcsError::unreadable(file, why));
                }
                _ => {}
            }
        }
        Ok(values)
    }

    fn keys(&self, file: &Path, section: &str) -> Result<BTreeSet<String>, VcsError> {
        let is_its = |key: &&str| {
            let variable = key
                .strip_prefix(section)
                .and_then(|it| it.strip_prefix('.'));
            variable.is_some_and(|variable| !variable.contains('.'))
        };
        // In the file a section has the name it has here, unless a character is escaped. One
        // that can't be read is git's to refuse.
        if let Ok(text) = std::fs::read(file) {
            let name = section.split_once('.').map_or(section, |(_, name)| name);
            let text = String::from_utf8_lossy(&text).to_ascii_lowercase();
            if !text.contains(&name.to_ascii_lowercase()) && !text.contains('\\') {
                return Ok(BTreeSet::new());
            }
        }
        let mut its = every_key(file)?;
        its.retain(|key| is_its(&key.as_str()));
        Ok(its)
    }

    fn set_values(
        &self,
        _: &Numbered,
        file: &Path,
        key: &str,
        values: &[Bytes],
    ) -> Result<(), VcsError> {
        let (folder, name) = beside(file)?;
        let set = |how: &str, value: &[&str]| {
            // A value may begin as an option does.
            let args = ["config", "--file", &name, how, "--", key];
            Self::run([&args[..], value].concat(), folder).map(drop)
        };
        let Some((first, more)) = values.split_first() else {
            return set("--unset-all", &[]);
        };
        let text = |value: &Bytes| {
            let text = String::from_utf8(value.0.clone());
            text.map_err(|_| VcsError::unreadable(file, format!("a value of {key} is no UTF-8")))
        };
        set("--replace-all", &[&text(first)?])?;
        more.iter()
            .try_for_each(|value| set("--add", &[&text(value)?]))
    }
}

fn beside(file: &Path) -> Result<(&Path, String), VcsError> {
    let folder = file.parent().unwrap_or(Path::new("."));
    let name = Path::new(file.file_name().unwrap_or_default());
    Ok((
        folder,
        GitArg::from_path(name, "config file")?.as_str().to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_section_is_found_however_it_is_written_and_a_file_git_refuses_is_refused() {
        let dir = crate::tempdir().unwrap();
        let file = dir.path().join("config");
        let keys = |section: &str| config_file().keys(&file, section);
        let has = |names: &[&str]| names.iter().map(|&name| name.to_owned()).collect();
        assert_eq!(keys("branch.feat").unwrap(), BTreeSet::new());
        for written in [
            "[branch \"feat\"]\n\tremote = origin\n",
            "[BRANCH \"feat\"] remote = origin\n",
            "[branch \"fe\\at\"]\n\tremote = origin\n",
            "[branch.FEAT]\n\tremote = origin\n",
        ] {
            std::fs::write(&file, written).unwrap();
            let found = keys("branch.feat").unwrap();
            assert_eq!(found, has(&["branch.feat.remote"]), "{written}");
            assert_eq!(keys("branch.other").unwrap(), BTreeSet::new(), "{written}");
        }
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        keys("branch.feat").unwrap_err();
    }
}
