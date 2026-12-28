//! The name a file, a link, a folder or a submodule has in a checkout, as git
//! records it: bytes, with `/` between the parts and none at the end.

use crate::manifest::RepoPath;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::ffi::OsStr;
use std::fmt;
use std::path::PathBuf;

/// Ordered by its bytes, as git sorts. It prints as it is where that is plain
/// text, and else as git quotes it: where it isn't UTF-8, or has a control
/// character, or begins with a quote, so that no two print alike. It reads back
/// from what it prints.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TreePath(Vec<u8>);

/// The disk here has no file of this name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoSuchName(TreePath);

impl TreePath {
    pub fn of_bytes(bytes: impl Into<Vec<u8>>) -> Self {
        Self(bytes.into())
    }

    /// Of a name that is text by itself, such as one a person wrote or jj has.
    pub fn of_text(text: &str) -> Self {
        Self(text.into())
    }

    /// Of a name that was read as text, with a replacement for what isn't: it
    /// may be another's.
    pub fn of_lossy(text: &str) -> Self {
        Self(text.into())
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// `None` where it isn't text, and so no name that rwv gives.
    pub(crate) fn as_text(&self) -> Option<&str> {
        std::str::from_utf8(&self.0).ok()
    }

    /// The name as those have it who read names with a replacement for what
    /// isn't text: it may be another's.
    pub(crate) fn to_lossy(&self) -> String {
        String::from_utf8_lossy(&self.0).into_owned()
    }

    /// The name below the root of its checkout, as the disk has it.
    pub fn on_disk(&self) -> Result<PathBuf, NoSuchName> {
        let named = self.as_os()?;
        Ok(match named.to_str() {
            Some(text) => crate::path_spelling::native_relative(text),
            None => named.into(),
        })
    }

    /// As a program is told it.
    pub(crate) fn as_os(&self) -> Result<&OsStr, NoSuchName> {
        let is_text = std::str::from_utf8(&self.0);
        #[cfg(unix)]
        {
            let has_any = !cfg!(target_vendor = "apple");
            let named = std::os::unix::ffi::OsStrExt::from_bytes(&self.0);
            (has_any || is_text.is_ok())
                .then_some(named)
                .ok_or_else(|| NoSuchName(self.clone()))
        }
        #[cfg(not(unix))]
        is_text
            .map(OsStr::new)
            .map_err(|_| NoSuchName(self.clone()))
    }

    /// What stands in this folder under `below`.
    pub(crate) fn join(&self, below: impl AsRef<[u8]>) -> Self {
        Self([&self.0, &b"/"[..], below.as_ref()].concat())
    }

    /// The folders above it, the outermost first.
    pub(crate) fn above(&self) -> impl Iterator<Item = Self> + '_ {
        let ends = self.0.iter().enumerate().filter(|(_, b)| **b == b'/');
        ends.map(|(end, _)| Self(self.0[..end].to_vec()))
    }

    pub(crate) fn is_below(&self, folder: &Self) -> bool {
        let below = self.0.strip_prefix(&folder.0[..]);
        below.is_some_and(|below| below.starts_with(b"/"))
    }
}

/// Only of one that stands in the source: how any other text was read, its
/// constructor names.
impl From<&'static str> for TreePath {
    fn from(text: &'static str) -> Self {
        Self::of_text(text)
    }
}

impl From<&RepoPath> for TreePath {
    fn from(path: &RepoPath) -> Self {
        Self::of_text(path.as_str())
    }
}

impl From<&TreePath> for TreePath {
    fn from(path: &TreePath) -> Self {
        path.clone()
    }
}

impl fmt::Display for TreePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match std::str::from_utf8(&self.0) {
            Ok(text) if is_plain(text) => f.write_str(text),
            _ => f.write_str(&quoted(&self.0)),
        }
    }
}

impl fmt::Debug for TreePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.to_string().fmt(f)
    }
}

impl Serialize for TreePath {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for TreePath {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = String::deserialize(from)?;
        let bytes = unquoted(&text).filter(|_| !text.is_empty());
        let unread = || serde::de::Error::custom(format!("{text:?} is no path in a checkout"));
        bytes.map(Self).ok_or_else(unread)
    }
}

impl fmt::Display for NoSuchName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let why = "no file here can have this name, which isn't UTF-8";
        write!(f, "{}: {why}", self.0)
    }
}

impl std::error::Error for NoSuchName {}

impl From<NoSuchName> for std::io::Error {
    fn from(why: NoSuchName) -> Self {
        Self::new(std::io::ErrorKind::InvalidInput, why)
    }
}

fn is_plain(text: &str) -> bool {
    !text.starts_with('"') && !text.bytes().any(|b| b.is_ascii_control())
}

/// Whether git quotes `b` in a path under `core.quotePath`.
pub(crate) fn is_quoted(b: u8) -> bool {
    !(0x20..0x7f).contains(&b) || b == b'"' || b == b'\\'
}

/// In double quotes with C escapes, and every other byte outside printable
/// ASCII in octal.
pub(crate) fn quoted(text: &[u8]) -> String {
    let mut out = String::from("\"");
    for b in text {
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\t' => out.push_str("\\t"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            0x07 => out.push_str("\\a"),
            0x08 => out.push_str("\\b"),
            0x0b => out.push_str("\\v"),
            0x0c => out.push_str("\\f"),
            b if is_quoted(*b) => out.push_str(&format!("\\{b:03o}")),
            b => out.push(char::from(*b)),
        }
    }
    out.push('"');
    out
}

/// What git quoted as `text`, which is itself where it begins with no quote.
pub(crate) fn unquoted(text: &str) -> Option<Vec<u8>> {
    let Some(inner) = text.strip_prefix('"') else {
        return Some(text.into());
    };
    let inner = inner.strip_suffix('"')?;
    let mut bytes = Vec::new();
    let mut chars = inner.bytes();
    while let Some(b) = chars.next() {
        if b != b'\\' {
            bytes.push(b);
            continue;
        }
        let escaped = chars.next()?;
        bytes.push(match escaped {
            b'"' => b'"',
            b'\\' => b'\\',
            b't' => b'\t',
            b'n' => b'\n',
            b'r' => b'\r',
            b'a' => 0x07,
            b'b' => 0x08,
            b'v' => 0x0b,
            b'f' => 0x0c,
            b'0'..=b'7' => {
                let digits = [escaped, chars.next()?, chars.next()?];
                let text = std::str::from_utf8(&digits).ok()?;
                u8::from_str_radix(text, 8).ok()?
            }
            _ => return None,
        });
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_path_prints_as_no_other_and_reads_back_from_that() {
        let names: [(&[u8], &str); 8] = [
            (b"in/a file", "in/a file"),
            ("caf\u{e9}".as_bytes(), "caf\u{e9}"),
            ("a\u{fffd}".as_bytes(), "a\u{fffd}"),
            (b"a\\377", "a\\377"),
            (b"a\nb\x1b\x7f", r#""a\nb\033\177""#),
            (b"in/a\xff\t", r#""in/a\377\t""#),
            (br#""a\377""#, r#""\"a\\377\"""#),
            (b"\"", r#""\"""#),
        ];
        for (bytes, shown) in names {
            let path = TreePath::of_bytes(bytes);
            assert_eq!(path.to_string(), shown);
            let spelled = serde_json::to_string(&path).unwrap();
            assert_eq!(spelled, serde_json::to_string(shown).unwrap());
            assert_eq!(serde_json::from_str::<TreePath>(&spelled).unwrap(), path);
        }
        for none in ["", "\"", "\"a", r#""\9""#, r#""\777""#] {
            let spelled = serde_json::to_string(none).unwrap();
            assert!(
                serde_json::from_str::<TreePath>(&spelled).is_err(),
                "{none}"
            );
        }
    }

    #[test]
    fn only_what_stands_in_a_folder_is_below_it() {
        let [folder, beside, below] = ["in", "in.d", "in/a/b"].map(TreePath::from);
        assert!(below.is_below(&folder) && !beside.is_below(&folder) && !folder.is_below(&folder));
        let above: Vec<_> = below.above().map(|above| above.to_string()).collect();
        assert_eq!(above, ["in", "in/a"]);
        assert_eq!(folder.join("a").join("b"), below);
    }

    #[test]
    fn a_name_that_is_not_text_goes_to_the_disk_whole_or_not_at_all() {
        let named = TreePath::of_bytes(*b"in/a\xff").on_disk();
        match cfg!(all(unix, not(target_vendor = "apple"))) {
            true => assert_eq!(
                named.unwrap().into_os_string().into_encoded_bytes(),
                b"in/a\xff"
            ),
            false => assert!(named
                .unwrap_err()
                .to_string()
                .starts_with(r#""in/a\377": "#)),
        }
        assert_eq!(
            TreePath::from("in/a").on_disk(),
            Ok(PathBuf::from("in").join("a"))
        );
    }
}
