//! The files an undo puts back that no store does.

use super::plan::Obstacle;
use crate::jj::present::index;
use crate::jj::{failed, gix_at, recording, OrFailed};
use crate::oplog::entry::Bytes;
use crate::oplog::Change;
use crate::path_spelling::{weave_relative, CanonicalPath};
use crate::state_file::StateFile;
use crate::vcs::{CommitId, Staging, VcsError};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

type Content = Option<Vec<u8>>;

#[derive(Debug, Clone)]
pub(super) struct FileGoes {
    pub(super) path: PathBuf,
    now: Content,
    to: Content,
}

/// Whether other verbs write entries of their own into the file at `path`,
/// which an undo then leaves.
fn is_shared(path: &Path) -> bool {
    let name = path.file_name();
    [StateFile::WorkspaceState, StateFile::WorkweaveIndex]
        .iter()
        .any(|file| name == Some(OsStr::new(file.file_name())))
}

/// `now` with all that differs between `from` and `to` as `to` has it; `None`
/// where something of that stands as neither has it.
fn merged(now: &Value, from: &Value, to: &Value) -> Option<Value> {
    if now == to || from == to {
        return Some(now.clone());
    }
    if now == from {
        return Some(to.clone());
    }
    let (Value::Object(now), Value::Object(from), Value::Object(to)) = (now, from, to) else {
        return None;
    };
    let mut all = Map::new();
    let added = to.keys().filter(|key| !now.contains_key(*key));
    for key in now.keys().chain(added) {
        let of = |map: &Map<String, Value>| map.get(key).cloned().unwrap_or(Value::Null);
        match merged(&of(now), &of(from), &of(to))? {
            Value::Null => {}
            value => {
                all.insert(key.clone(), value);
            }
        }
    }
    Some(Value::Object(all))
}

/// What `path`, which reads `now`, comes to hold where the undo takes it from
/// `from` to `to`; `None` where it holds something else.
fn goes(path: &Path, now: &Content, from: &Content, to: &Content) -> Option<Content> {
    if now == from || now == to {
        return Some(to.clone());
    }
    if !is_shared(path) {
        return None;
    }
    let value = |content: &Content| match content {
        Some(bytes) => serde_json::from_slice(bytes).ok(),
        None => Some(Value::Object(Map::new())),
    };
    let left = merged(&value(now)?, &value(from)?, &value(to)?)?;
    let bytes = serde_json::to_vec_pretty(&left).ok()?;
    Some(Some(bytes))
}

fn read(path: &Path) -> Result<Content, VcsError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(_) if path.symlink_metadata().is_err() => Ok(None),
        Err(e) => Err(failed(format!("read {}", path.display()), format!("{e:#}"))),
    }
}

/// The checkout the file at `path` is in, and the file's name there.
fn in_checkout(path: &Path) -> Option<(gix::Repository, String)> {
    let git = gix_at(path.parent().filter(|dir| dir.is_dir())?).ok()?;
    let below = path.strip_prefix(git.workdir()?).ok()?;
    let below = weave_relative(below);
    Some((git, below))
}

/// Whether the file at `path` is as the commit its checkout stands on has it.
fn is_committed(path: &Path) -> Result<bool, VcsError> {
    let Some((git, below)) = in_checkout(path) else {
        return Ok(false);
    };
    let on = crate::jj::present::head::on(&git)?;
    let committed = crate::jj::engine::index_entries(&git, on.commit())?;
    let stands = index::stored(&git, &index::open(&git)?, &below)?;
    Ok(stands.is_some() && stands.as_ref() == committed.get(&below))
}

/// Take back out of git's index each file of `changes`, just put back, that is
/// marked for the next commit as the verb wrote it. One marked as neither the
/// verb wrote it, nor the file nor the commit has it, is named and stays.
pub(in crate::jj) fn unmark(changes: &[Change]) -> Result<(), VcsError> {
    let mut written: BTreeMap<&str, Vec<&[u8]>> = BTreeMap::new();
    for change in changes {
        if let Change::File { path, new, .. } = change {
            let news = written.entry(path).or_default();
            news.extend(new.iter().map(|new| new.0.as_slice()));
        }
    }
    for (path, news) in written {
        let path = Path::new(path);
        let Some((git, below)) = in_checkout(path) else {
            continue;
        };
        let held = index::open(&git)?;
        let Some((_, marked)) = index::staged(&held).get(&below).copied() else {
            continue;
        };
        let mut files = index::Files::of(&git, &held)?;
        if files.entry(&below)?.is_some_and(|(_, now)| now == marked) {
            continue;
        }
        let on = crate::jj::present::head::on(&git)?;
        let committed = crate::jj::engine::index_entries(&git, on.commit())?;
        if committed.get(&below).is_some_and(|(_, id)| *id == marked) {
            continue;
        }
        let mut is_the_verbs = false;
        for new in news {
            is_the_verbs |= files.blob_of(&below, new)? == marked;
        }
        match is_the_verbs {
            true => index::stage(&git, on.commit(), Staging::Unstage(&[&below]))?,
            false => eprintln!(
                "rwv: {} is marked for the next commit with other content than it has, and stays \
                 so: `git -C {} diff --cached {below}` shows it",
                path.display(),
                crate::workspace::quoted(git.workdir().unwrap_or(path)),
            ),
        }
    }
    Ok(())
}

/// Whether one of `changes` moves the checkout the file at `path` is in between
/// two commits that differ in it.
fn follows_its_checkout(primary: &Path, path: &Path, changes: &[Change]) -> Result<bool, VcsError> {
    let Some((git, below)) = in_checkout(path) else {
        return Ok(false);
    };
    let top = git.workdir().map(CanonicalPath::of);
    for change in changes {
        let Change::Checkout {
            repo,
            checkout,
            old: Some(old),
            new: Some(new),
            ..
        } = change
        else {
            continue;
        };
        let Ok(store) = recording::store_of(primary, repo) else {
            continue;
        };
        let dir = recording::checkout_called(&gix_at(&store)?, checkout)?;
        if dir.is_none() || dir.as_deref().map(CanonicalPath::of) != top {
            continue;
        }
        let held = |id: &str| -> Result<_, VcsError> {
            let at = CommitId::parse(id).or_failed("read a log entry")?;
            Ok(index::entries_of(&git, &at)?.get(&below).cloned())
        };
        if held(old)? != held(new)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The files `changes` name and no store brings back, each with where it goes. `moved` gives each
/// directory that comes back by another path.
pub(super) fn plan(
    primary: &Path,
    changes: &[Change],
    moved: &[(PathBuf, PathBuf)],
    unfinished: bool,
    obstacles: &mut Vec<Obstacle>,
) -> Result<Vec<FileGoes>, VcsError> {
    let mut all: Vec<(PathBuf, Vec<Content>)> = Vec::new();
    let mut last_at = Vec::new();
    for (i, change) in changes.iter().enumerate() {
        let Change::File { path, old, new } = change else {
            continue;
        };
        let path = PathBuf::from(path);
        let content = |held: &Option<Bytes>| held.as_ref().map(|b| b.0.clone());
        let is_it =
            |(known, _): &(PathBuf, _)| CanonicalPath::of(known) == CanonicalPath::of(&path);
        let at = all.iter().position(is_it).unwrap_or_else(|| {
            all.push((path.clone(), vec![content(old)]));
            last_at.push(i);
            all.len() - 1
        });
        all[at].1.push(content(new));
        last_at[at] = i;
    }
    let mut found = Vec::new();
    for ((path, states), last) in all.into_iter().zip(last_at) {
        if follows_its_checkout(primary, &path, &changes[last..])? {
            continue;
        }
        let path = moved
            .iter()
            .find_map(|(old, new)| Some(new.join(path.strip_prefix(old).ok()?)))
            .unwrap_or(path);
        let now = read(&path)?;
        let (Some(left), Some(to)) = (states.first(), states.last()) else {
            continue;
        };
        let from = match unfinished && states.contains(&now) {
            true => &now,
            false => left,
        };
        let goes = match goes(&path, &now, from, to) {
            None if unfinished && is_committed(&path)? => Some(to.clone()),
            goes => goes,
        };
        match goes {
            Some(to) if to == now => {}
            Some(to) => found.push(FileGoes { path, now, to }),
            None if unfinished => {
                eprintln!("rwv: {} was changed since, and stays", path.display());
            }
            None => obstacles.push(Obstacle::FileChanged { path }),
        }
    }
    Ok(found)
}

impl FileGoes {
    pub(super) fn said(&self) -> Change {
        Change::File {
            path: self.path.to_string_lossy().into_owned(),
            old: self.now.clone().map(Bytes),
            new: self.to.clone().map(Bytes),
        }
    }

    pub(super) fn is_rwvs_own(&self) -> bool {
        is_shared(&self.path)
    }

    /// Another rwv may write the workweave index meanwhile, so what the undo
    /// does to it is done to what it holds once claimed.
    pub(super) fn make(&self) -> anyhow::Result<()> {
        if self.path.file_name() != Some(OsStr::new(StateFile::WorkweaveIndex.file_name())) {
            return self.write(&self.to);
        }
        let store = self.path.parent().unwrap_or(&self.path);
        let claim = crate::workweave_index::claim_in(store)?;
        let made = read(&self.path).map_err(Into::into).and_then(|now| {
            let to = goes(&self.path, &now, &self.now, &self.to);
            self.write(&to.ok_or_else(|| {
                failed(
                    format!("put {} back", self.path.display()),
                    "another rwv changed the same workweave in it",
                )
            })?)
        });
        crate::durable_file::after_release(made, claim.release().map_err(Into::into))
    }

    fn write(&self, to: &Content) -> anyhow::Result<()> {
        let what = format!("put {} back", self.path.display());
        if let Some((git, below)) = in_checkout(&self.path) {
            index::forget_stat(&git, &below)?;
        }
        match to {
            Some(to) => crate::durable_file::replace(&self.path, to).or_failed(&what)?,
            None => crate::durable_file::remove_named(&self.path).or_failed(&what)?,
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_others_wrote_into_a_shared_file_stays_and_what_clashes_is_refused() {
        let from = json!({"base": "/b", "of": {"one": 1}});
        let to = json!({"base": "/b", "of": {"one": 1, "two": {"at": 2}}});
        let now = json!({"base": "/b", "of": {"one": 1, "three": 3}});
        let all = json!({"base": "/b", "of": {"one": 1, "three": 3, "two": {"at": 2}}});
        assert_eq!(merged(&now, &from, &to), Some(all.clone()));
        assert_eq!(merged(&all, &to, &from), Some(now));
        assert_eq!(merged(&to, &from, &to), Some(to.clone()));
        let other = json!({"base": "/b", "of": {"one": 1, "two": {"at": 9}}});
        assert_eq!(merged(&other, &from, &to), None);
        assert_eq!(merged(&other, &to, &from), None);
    }
}
