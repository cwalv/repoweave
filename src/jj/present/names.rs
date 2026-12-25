//! What a disk makes of git's names. It may take two paths of a commit for one
//! file, or list a file under another spelling than git's, and it answers that
//! path by path. A fold only picks the names worth asking about.

use super::index;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::Metadata;
use std::path::{Path, PathBuf};

fn folded(name: &str) -> String {
    let apart = |name: String| gix::utils::str::decompose(name.into()).into_owned();
    let upper = apart(name.to_owned()).to_lowercase().to_uppercase();
    apart(upper.to_lowercase())
}

/// `path` and each directory above it.
fn with_above(path: &str) -> impl Iterator<Item = &str> {
    let above = path.match_indices('/').map(|(at, _)| &path[..at]);
    above.chain([path])
}

#[cfg(unix)]
fn is_one_file(a: &Metadata, b: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

#[cfg(not(unix))]
fn is_one_file(_: &Metadata, _: &Metadata) -> bool {
    true
}

/// A checkout's directories, each listed again only for a name not yet seen in
/// it.
struct Disk<'a> {
    top: &'a Path,
    listed: RefCell<HashMap<PathBuf, Vec<String>>>,
}

impl Disk<'_> {
    /// The spelling the disk lists what stands at `path` under, as far as the
    /// first part that is no directory.
    fn spelled(&self, path: &str) -> Option<String> {
        let mut spelled = String::new();
        for name in path.split('/') {
            let dir = self.top.join(&spelled);
            let stands = dir.join(name).symlink_metadata().ok()?;
            if !spelled.is_empty() {
                spelled.push('/');
            }
            spelled.push_str(&self.listing_of(dir, name, &stands));
            if !stands.is_dir() {
                break;
            }
        }
        Some(spelled)
    }

    fn listing_of(&self, dir: PathBuf, name: &str, stands: &Metadata) -> String {
        let fold = folded(name);
        let is_it = |listed: &&String| {
            folded(listed) == fold
                && dir
                    .join(listed)
                    .symlink_metadata()
                    .is_ok_and(|meta| is_one_file(&meta, stands))
        };
        let find = |names: &Vec<String>| {
            let exact = names.iter().find(|listed| *listed == name);
            exact.or_else(|| names.iter().find(is_it)).cloned()
        };
        let known = self.listed.borrow().get(&dir).and_then(find);
        if let Some(known) = known {
            return known;
        }
        let entries = std::fs::read_dir(&dir).into_iter().flatten().flatten();
        let names = entries
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        let found = find(&names);
        self.listed.borrow_mut().insert(dir, names);
        found.unwrap_or_else(|| name.to_owned())
    }
}

/// Whether anything stands at `path`, or in place of a directory above it.
pub(in crate::jj) fn occupied(top: &Path, path: &str) -> bool {
    index::cut_off_by(top, path).is_some() || top.join(path).symlink_metadata().is_ok()
}

/// Which of a tree's paths each file of a checkout is.
pub(in crate::jj) struct Names<'a> {
    disk: Disk<'a>,
    tracked: BTreeSet<&'a str>,
    by_fold: OnceCell<HashMap<String, Vec<&'a str>>>,
}

impl<'a> Names<'a> {
    pub(in crate::jj) fn new(top: &'a Path, tracked: impl IntoIterator<Item = &'a String>) -> Self {
        Self {
            disk: Disk {
                top,
                listed: RefCell::default(),
            },
            tracked: tracked.into_iter().map(String::as_str).collect(),
            by_fold: OnceCell::new(),
        }
    }

    /// The tracked paths the file at `path` answers to, first the one it is:
    /// the one spelled as the disk spells it, else the first in order.
    pub(in crate::jj) fn sharing(&self, path: &str) -> Vec<&'a str> {
        let Some(at) = self.disk.spelled(path) else {
            return Vec::new();
        };
        let by_fold = self.by_fold.get_or_init(|| {
            let mut by_fold: HashMap<String, Vec<&'a str>> = HashMap::new();
            for path in &self.tracked {
                by_fold.entry(folded(path)).or_default().push(path);
            }
            by_fold
        });
        let mut sharing: Vec<&str> = by_fold
            .get(&folded(&at))
            .into_iter()
            .flatten()
            .copied()
            .filter(|twin| *twin == at || self.disk.spelled(twin).as_deref() == Some(&at))
            .collect();
        sharing.sort_by_key(|twin| *twin != at);
        sharing
    }

    /// The tracked path the file at `path` is; of a directory, one it holds,
    /// unless it is a repository, which git tracks as one.
    pub(in crate::jj) fn owner(&self, path: &str) -> Option<&'a str> {
        let at = self.disk.spelled(path)?;
        let stands = self.disk.top.join(&at);
        let is_dir = stands.symlink_metadata().ok()?.is_dir();
        if !is_dir || stands.join(".git").symlink_metadata().is_ok() {
            if let Some(exact) = self.tracked.get(at.as_str()) {
                return Some(exact);
            }
        }
        match is_dir {
            true => index::files_under(self.disk.top, &at)
                .iter()
                .find_map(|file| self.owner(file)),
            false => self.sharing(path).first().copied(),
        }
    }

    /// How the disk lists what stands at `path`, as far as the first part that
    /// is no directory.
    pub(in crate::jj) fn spelled(&self, path: &str) -> Option<String> {
        self.disk.spelled(path)
    }

    /// Whether one of the two is the other or a folder over it, as the disk
    /// has them. Where neither stands, `folds` says whether it takes names that
    /// differ in case for one.
    pub(in crate::jj) fn meet(&self, one: &str, other: &str, folds: bool) -> bool {
        let within = |path: &str, of: &str| {
            let rest = path.strip_prefix(of);
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        let meet = |one: &str, other: &str| within(one, other) || within(other, one);
        meet(one, other)
            || match (self.spelled(one), self.spelled(other)) {
                (Some(one), Some(other)) => meet(&one, &other),
                (None, None) => folds && meet(&folded(one), &folded(other)),
                _ => false,
            }
    }

    pub(in crate::jj) fn is_spelled(&self, path: &str) -> bool {
        self.disk.spelled(path).as_deref() == Some(path)
    }

    /// Whether what stands at `path` is another tracked path's.
    pub(in crate::jj) fn is_shadowed(&self, path: &str) -> bool {
        self.owner(path).is_some_and(|owner| owner != path)
    }

    /// The tracked paths with no file of their own, of those that the disk may
    /// take for one of `paths`, or for a name above or below it.
    pub(in crate::jj) fn fileless<'p>(
        &self,
        paths: impl IntoIterator<Item = &'p String>,
    ) -> BTreeSet<String> {
        let folds: HashSet<String> = paths.into_iter().map(|path| folded(path)).collect();
        let and_above: HashSet<&str> = folds.iter().flat_map(|fold| with_above(fold)).collect();
        let beside = |path: &str| {
            let fold = folded(path);
            and_above.contains(fold.as_str()) || with_above(&fold).any(|at| folds.contains(at))
        };
        let tracked = self.tracked.iter().copied();
        tracked
            .filter(|path| beside(path) && self.is_shadowed(path))
            .map(str::to_owned)
            .collect()
    }

    /// The files at or below `path`, or above it, that are no tracked path's.
    pub(in crate::jj) fn strangers(&self, path: &str) -> Vec<String> {
        let Some(at) = self.disk.spelled(path) else {
            return Vec::new();
        };
        let stands = self.disk.top.join(&at).symlink_metadata();
        let files = match stands.is_ok_and(|meta| meta.is_dir()) {
            true => index::files_under(self.disk.top, &at),
            false => vec![at],
        };
        files
            .into_iter()
            .filter(|file| self.owner(file).is_none())
            .collect()
    }

    /// What an operator is to move away for a file to stand at `path`: the
    /// strangers there, as the disk spells them, a nested repository as one.
    pub(in crate::jj) fn in_the_way(&self, path: &str) -> BTreeSet<String> {
        let strangers = self.strangers(path);
        let repository = |file: &str| {
            let above = file.strip_suffix("/.git");
            let above = above.or_else(|| file.split_once("/.git/").map(|(above, _)| above));
            above.map(|above| format!("{above}/"))
        };
        let nested: Vec<String> = strangers.iter().filter_map(|f| repository(f)).collect();
        let named = |file: String| match nested.iter().find(|above| file.starts_with(*above)) {
            Some(above) => above.trim_end_matches('/').to_owned(),
            None => file,
        };
        strangers.into_iter().map(named).collect()
    }
}
