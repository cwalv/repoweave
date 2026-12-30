//! A part of a file that a person writes in too: what a change of it leads
//! from and to is the part, and never the file around it.

use super::region::EitherOf;
use super::{Between, Bytes};
use crate::address;
use crate::path_spelling::CanonicalPath;
use crate::vcs::ConfigFile;
use crate::whose::change::{CheckoutAt, ConfigAt, LineAt, StoreAt, Thing};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PartAt {
    Config(ConfigAt),
    /// A line of what a store has git ignore in all its checkouts.
    Excluded(LineAt),
    Region(EitherOf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfPart {
    /// Every value of a key in the order they stand, a line where there is one,
    /// and each stretch of a region.
    pub(crate) sides: Between<PartAt, Vec<Bytes>>,
    pub(crate) file: FileThen,
}

impl OfPart {
    pub(super) fn reversed(self) -> Self {
        let sides = self.sides.reversed();
        Self { sides, ..self }
    }
}

impl std::fmt::Display for PartAt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.thing().fmt(f)
    }
}

/// Whether the file around a part stood when the plan was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileThen {
    Stood,
    WasNone,
}

impl PartAt {
    pub(crate) fn thing(&self) -> Thing {
        match self {
            Self::Config(at) => Thing::Config(at.clone()),
            Self::Excluded(at) => Thing::Line(at.clone()),
            Self::Region(it) => Thing::Region(it.at.clone()),
        }
    }

    /// The store whose own file it is in.
    pub(crate) fn store(&self) -> Option<&StoreAt> {
        match self {
            Self::Config(at) => Some(&at.store),
            Self::Excluded(at) => Some(&at.store),
            Self::Region(_) => None,
        }
    }

    pub(crate) fn in_folder(mut self, spelled: &dyn Fn(PathBuf) -> PathBuf) -> Self {
        let folder = match &mut self {
            Self::Config(ConfigAt { store, .. }) | Self::Excluded(LineAt { store, .. }) => {
                &mut store.0
            }
            Self::Region(it) => {
                let CheckoutAt(checkout) = &mut it.at.file.checkout;
                checkout
            }
        };
        *folder = spelled(std::mem::take(folder));
        self
    }

    /// The one spelling of it. Git reads a key's first and last word in
    /// whatever case they are written.
    pub(super) fn named(self) -> Self {
        match self.in_folder(&|at| CanonicalPath::of(&at).into_path_buf()) {
            Self::Config(mut at) => {
                if let Some((section, rest)) = at.key.split_once('.') {
                    let (named, last) = rest.rsplit_once('.').map_or(("", rest), |(named, _)| {
                        (&rest[..=named.len()], &rest[named.len() + 1..])
                    });
                    let folded = |word: &str| word.to_lowercase();
                    at.key = format!("{}.{named}{}", folded(section), folded(last));
                }
                Self::Config(at)
            }
            other => other,
        }
    }

    /// Whether it holds a secret by what it is, or has one in its name.
    pub(super) fn is_a_secret(&self) -> bool {
        let Self::Config(at) = self else {
            return false;
        };
        let key = at.key.to_lowercase();
        key.starts_with("credential.")
            || key.ends_with(".extraheader")
            || address::hidden(&at.key) != at.key
    }

    pub(crate) fn file(&self) -> PathBuf {
        match self {
            Self::Config(at) => at.store.0.join("config"),
            Self::Excluded(at) => at.store.0.join("info").join("exclude"),
            Self::Region(it) => it.at.file.on_disk(),
        }
    }
}

/// What `at` is in `file`, a copy of its own file or that itself, and `None`
/// where somebody changed a region of rwv's. A link would be a file once a new
/// text stands there.
pub(crate) fn part_in(
    config: &dyn ConfigFile,
    file: &Path,
    at: &PartAt,
) -> Result<Option<Vec<Bytes>>, String> {
    if file.is_symlink() {
        return Err(format!(
            "{} is a link, which rwv doesn't write through",
            file.display()
        ));
    }
    match at {
        PartAt::Config(at) => {
            let values = config.values(file, &at.key);
            values.map(Some).map_err(|e| format!("{e:#}"))
        }
        PartAt::Excluded(at) if at.line.is_empty() || at.line.contains(['\n', '\r']) => {
            Err(format!("{:?} is no line", at.line))
        }
        PartAt::Excluded(at) => {
            let text = text_at(file)?.unwrap_or_default();
            let stands = text
                .split(|byte| *byte == b'\n')
                .any(|one| says(one, &at.line));
            Ok(Some(line_where(stands, &at.line)))
        }
        PartAt::Region(it) => it.which_in(file),
    }
}

/// The text at `at`, `None` where nothing stands.
pub(crate) fn text_at(at: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(at) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{e:#}")),
    }
}

pub(super) fn line_where(stands: bool, line: &str) -> Vec<Bytes> {
    let line = || Bytes(line.as_bytes().to_vec());
    Vec::from_iter(stands.then(line))
}

/// Whichever way `one` ends.
fn says(one: &[u8], line: &str) -> bool {
    one.strip_suffix(b"\r").unwrap_or(one) == line.as_bytes()
}

/// `text` with `line` as its last, or with no such line.
pub(crate) fn with_line(text: &[u8], line: &str, stands: bool) -> Vec<u8> {
    let mut to = Vec::new();
    if stands {
        to.extend_from_slice(text);
        if !text.is_empty() && !text.ends_with(b"\n") {
            to.push(b'\n');
        }
        to.extend_from_slice(line.as_bytes());
        to.push(b'\n');
        return to;
    }
    for one in text.split_inclusive(|byte| *byte == b'\n') {
        if !says(one.strip_suffix(b"\n").unwrap_or(one), line) {
            to.extend_from_slice(one);
        }
    }
    to
}
