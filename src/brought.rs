//! A folder aside for what a verb brings before its plan: beside the place that
//! the plan puts it in, on the same disk, and out of git's sight. A run that is cut short
//! leaves it, with what had come by then.

use crate::liveness::{body_of, holder_is_gone, host};
use crate::path_spelling::CanonicalPath;
use crate::plan::Change;
use crate::views::Views;
use crate::workspace::{candidate_segments, projects_dir};
use crate::writer::entry::{Entries, Entry};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Its run's pid comes after this.
const PREFIX: &str = ".rwv-brought-";

/// The one file that is there before anything has come, and its text.
const IGNORES: [&str; 2] = [".gitignore", "/*\n"];

/// To work in until the plan takes what is in it. What it didn't take goes with
/// this.
pub(crate) struct Brought {
    _aside: tempfile::TempDir,
    at: PathBuf,
    views: Views,
}

impl Brought {
    /// In the nearest folder above `place` that there is, in the weave at `root`. Those
    /// that other runs left empty there go.
    pub(crate) fn beside(root: &Path, place: &Path) -> std::io::Result<Self> {
        for folder in above(root, place) {
            for left in left_in(folder) {
                if files_below(&left).next().is_none() && !is_awaited(root, &left) {
                    let _ = std::fs::remove_file(left.join(IGNORES[0]));
                    remove_folders(&left);
                }
            }
        }
        let above = place.ancestors().skip(1).find(|above| above.is_dir());
        let above = above.unwrap_or(Path::new("."));
        let aside = tempfile::Builder::new()
            .prefix(&format!("{PREFIX}{}-", std::process::id()))
            .tempdir_in(above)?;
        std::fs::write(aside.path().join(IGNORES[0]), IGNORES[1])?;
        let at = aside
            .path()
            .join(place.file_name().unwrap_or(OsStr::new("new")));
        Ok(Self {
            _aside: aside,
            at,
            views: Views::new(),
        })
    }

    /// Where it is to be brought, and nothing stands until then.
    pub(crate) fn at(&self) -> &Path {
        &self.at
    }

    /// What is known of it once it is there: nobody else changes it.
    pub(crate) fn views(&self) -> &Views {
        &self.views
    }

    /// Whether no plan has taken it yet.
    pub(crate) fn waits(&self) -> bool {
        self.at.exists()
    }
}

/// The folders with a file in them that runs which were cut short left in the weave at
/// `root`, each with the bytes in it, but for those that the next command still takes a
/// clone from. They lie beside where a member or a project goes, `places` among those.
pub(crate) fn left_below(root: &Path, places: &[PathBuf]) -> BTreeMap<PathBuf, u64> {
    let segments = candidate_segments(root).into_iter();
    let segments = segments.map(|segment| root.join(segment));
    let mut folders = BTreeSet::from([root.to_path_buf()]);
    for segment in segments.chain([projects_dir(root)]) {
        folders.extend(crate::trash::undotted_dirs(&segment));
        folders.insert(segment);
    }
    let above = places.iter().flat_map(|place| above(root, place));
    folders.extend(above.map(Path::to_path_buf));
    let left = folders.iter().flat_map(|folder| left_in(folder));
    let left = left.filter(|left| !is_awaited(root, left));
    let with_bytes = left.filter_map(|left| {
        let mut files = files_below(&left).peekable();
        files.peek()?;
        let bytes = files.sum();
        Some((left, bytes))
    });
    with_bytes.collect()
}

fn above<'a>(root: &'a Path, place: &'a Path) -> impl Iterator<Item = &'a Path> {
    let above = place.ancestors().skip(1);
    above.take_while(move |folder| folder.strip_prefix(root).is_ok())
}

/// Whether an open entry of the weave at `root` may still lead a clone out of `left` or
/// back into it.
fn is_awaited(root: &Path, left: &Path) -> bool {
    let root = root.to_path_buf();
    let Ok(open) = (Entries { root }).open() else {
        return true;
    };
    let left = CanonicalPath::of(left);
    let waits_there = |change: &Change| match change {
        Change::Clone(it) => {
            let waits = it.waits.as_ref();
            waits.is_some_and(|at| left.contains(&CanonicalPath::of(at)))
        }
        _ => false,
    };
    let mut changes = open.entries.iter().flat_map(Entry::changes);
    !open.unreadable.is_empty() || changes.any(waits_there)
}

/// Those in `folder` whose run is over.
fn left_in(folder: &Path) -> Vec<PathBuf> {
    let host = host();
    let is_left = |name: &OsStr| {
        let pid = name.to_str().and_then(|name| name.strip_prefix(PREFIX));
        let pid = pid.and_then(|rest| rest.split_once('-')?.0.parse().ok());
        pid.is_some_and(|pid| holder_is_gone(&body_of(pid, &host)))
    };
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let left = entries.filter(|entry| {
        is_left(&entry.file_name()) && entry.file_type().is_ok_and(|kind| kind.is_dir())
    });
    left.map(|entry| entry.path()).collect()
}

pub(crate) fn size_in_words(bytes: u64) -> String {
    let units = [(1_000_000_000, "GB"), (1_000_000, "MB"), (1_000, "kB")];
    match units.into_iter().find(|(unit, _)| bytes >= *unit) {
        Some((unit, name)) => format!("{:.1} {name}", bytes as f64 / unit as f64),
        None => format!("{bytes} bytes"),
    }
}

/// The bytes of each thing that came below `folder` and is no folder. One that can't be
/// read has something in it.
fn files_below(folder: &Path) -> impl Iterator<Item = u64> {
    let [name, text] = IGNORES;
    let ignores = folder.join(name);
    let is_ours = move |at: &Path| {
        at == ignores && std::fs::read_to_string(at).is_ok_and(|stands| stands == text)
    };
    let mut folders = vec![folder.to_path_buf()];
    let mut entries: Option<std::fs::ReadDir> = None;
    std::iter::from_fn(move || loop {
        let Some(entry) = entries.as_mut().and_then(Iterator::next) else {
            match std::fs::read_dir(folders.pop()?) {
                Ok(next) => entries = Some(next),
                Err(_) => return Some(0),
            }
            continue;
        };
        let meta = entry.and_then(|entry| Ok((entry.path(), entry.metadata()?)));
        match meta {
            Ok((at, meta)) if meta.is_dir() => folders.push(at),
            Ok((at, _)) if is_ours(&at) => {}
            Ok((_, meta)) => return Some(meta.len()),
            Err(_) => return Some(0),
        }
    })
}

/// What has come into one by now stays.
fn remove_folders(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            remove_folders(&entry.path());
        }
    }
    let _ = std::fs::remove_dir(folder);
}
