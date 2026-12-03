//! `ignore-if-unknown`: the keys of `rwv.toml` a release that does not know
//! them reads as absent rather than refusing. Each entry is a dotted key path,
//! `*` standing for any one map key or array element; it names a key, and
//! whatever the key holds is ignored with it.

use super::census::{KeyPath, Segment};
use std::fmt;

/// The top-level key that holds the list.
pub const KEY: &str = "ignore-if-unknown";

/// The keys this release writes that an older one may read as absent, by
/// schema path. Only a key introduced after the first release that reads the
/// list goes here, and only one whose absence keeps the operator's intent: a
/// key whose absence loosens what rwv guards is never listed, so an older
/// release refuses it. Every manifest-writing verb lists each one present.
pub const IGNORABLE: &[&str] = &[];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Key(String),
    Any,
}

/// One entry of the list, parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    spelled: String,
    parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternError {
    pub entry: String,
    reason: &'static str,
}

impl fmt::Display for PatternError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`{KEY}` entry \"{}\" {}: an entry is a dotted key path, `*` standing for any one \
             map key or array element",
            self.entry, self.reason
        )
    }
}

impl std::error::Error for PatternError {}

impl Pattern {
    pub fn parse(entry: &str) -> Result<Self, PatternError> {
        let fail = |reason| PatternError {
            entry: entry.to_owned(),
            reason,
        };
        let mut parts = Vec::new();
        let mut rest = entry.trim();
        loop {
            rest = rest.trim_start();
            let (part, after) = if let Some(after) = rest.strip_prefix('*') {
                (Part::Any, after)
            } else if rest.starts_with('"') || rest.starts_with('\'') {
                let close = quoted_len(rest).ok_or_else(|| fail("leaves a quote open"))?;
                let key = toml::from_str::<toml::Table>(&format!("v = {}", &rest[..close]))
                    .ok()
                    .and_then(|table| table.get("v").and_then(|v| v.as_str()).map(str::to_owned))
                    .ok_or_else(|| fail("holds a quoted key TOML does not read"))?;
                (Part::Key(key), &rest[close..])
            } else {
                let end = rest
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
                    .unwrap_or(rest.len());
                if end == 0 {
                    return Err(fail("holds an empty or unspellable key"));
                }
                (Part::Key(rest[..end].to_owned()), &rest[end..])
            };
            parts.push(part);
            let after = after.trim_start();
            if after.is_empty() {
                break;
            }
            rest = after
                .strip_prefix('.')
                .ok_or_else(|| fail("holds something other than a `.` between keys"))?;
        }
        Ok(Self {
            spelled: entry.to_owned(),
            parts,
        })
    }

    pub fn spelled(&self) -> &str {
        &self.spelled
    }

    /// This entry with the member key `from` renamed `to`, where it names
    /// that member by its key rather than by `*`.
    pub fn with_member_renamed(&self, from: &str, to: &str) -> Self {
        let renames = |at: usize, part: &Part| {
            at == 1
                && matches!(self.parts.first(), Some(Part::Key(table)) if table == "repositories")
                && matches!(part, Part::Key(member) if member == from)
        };
        if !self
            .parts
            .iter()
            .enumerate()
            .any(|(at, part)| renames(at, part))
        {
            return self.clone();
        }
        let parts: Vec<Part> = self
            .parts
            .iter()
            .enumerate()
            .map(|(at, part)| match renames(at, part) {
                true => Part::Key(to.to_owned()),
                false => part.clone(),
            })
            .collect();
        let spelled = parts
            .iter()
            .map(|part| match part {
                Part::Any => "*".to_owned(),
                Part::Key(key) => toml_edit::Key::new(key.as_str())
                    .display_repr()
                    .into_owned(),
            })
            .collect::<Vec<_>>()
            .join(".");
        Self { spelled, parts }
    }

    pub fn matches(&self, path: &[Segment]) -> bool {
        self.parts.len() == path.len()
            && self
                .parts
                .iter()
                .zip(path)
                .all(|(part, segment)| match (part, segment) {
                    (Part::Any, _) => true,
                    (Part::Key(key), Segment::Key(name)) => key == name,
                    (Part::Key(_), Segment::Index(_)) => false,
                })
    }
}

/// Every key path `document` holds, tables and the keys of tables inside
/// arrays included.
fn present_paths(document: &toml::Table) -> Vec<KeyPath> {
    fn walk(value: &toml::Value, at: &mut KeyPath, out: &mut Vec<KeyPath>) {
        match value {
            toml::Value::Table(table) => {
                for (key, inner) in table {
                    at.push(Segment::Key(key.clone()));
                    out.push(at.clone());
                    walk(inner, at, out);
                    at.pop();
                }
            }
            toml::Value::Array(items) => {
                for (index, inner) in items.iter().enumerate() {
                    at.push(Segment::Index(index));
                    walk(inner, at, out);
                    at.pop();
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(
        &toml::Value::Table(document.clone()),
        &mut Vec::new(),
        &mut out,
    );
    out
}

/// The list a writer leaves, given what the file holds: every entry naming a
/// key present that this release does not know, and every schema path of
/// `ignorable` naming a key present that it does. An entry naming nothing
/// present, or a known key `ignorable` does not hold, goes. Sorted.
fn converged(
    listed: &[Pattern],
    present: &[KeyPath],
    unknown: &[KeyPath],
    ignorable: &[&str],
) -> Vec<String> {
    let known = |path: &KeyPath| !unknown.contains(path);
    let mut kept: Vec<String> = listed
        .iter()
        .filter(|pattern| {
            present.iter().any(|path| {
                pattern.matches(path) && (!known(path) || ignorable.contains(&pattern.spelled()))
            })
        })
        .map(|pattern| pattern.spelled().to_owned())
        .collect();
    for schema in ignorable {
        let Ok(pattern) = Pattern::parse(schema) else {
            continue;
        };
        if present
            .iter()
            .any(|path| known(path) && pattern.matches(path))
        {
            kept.push((*schema).to_owned());
        }
    }
    kept.sort();
    kept.dedup();
    kept
}

/// `text`, whose parse is `document` and whose keys this release does not
/// know stand at `unknown`, with its list as [`converged`] leaves it.
pub(super) fn converge(
    text: &str,
    document: &toml::Table,
    unknown: &[KeyPath],
    ignorable: &[&str],
) -> String {
    let listed: Vec<Pattern> = document
        .get(KEY)
        .and_then(toml::Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(toml::Value::as_str)
                .filter_map(|entry| Pattern::parse(entry).ok())
                .collect()
        })
        .unwrap_or_default();
    let present = present_paths(document);
    written(text, &converged(&listed, &present, unknown, ignorable))
}

/// Each entry of `listed` naming a key `document` holds that this release
/// knows, with that key's path: an entry no binary that knows the key needs,
/// and which an older one would read as leave to ignore it.
pub(super) fn naming_known(
    listed: &[Pattern],
    document: &toml::Table,
    unknown: &[KeyPath],
    ignorable: &[&str],
) -> Vec<(String, KeyPath)> {
    let present = present_paths(document);
    listed
        .iter()
        .filter(|pattern| !ignorable.contains(&pattern.spelled()))
        .flat_map(|pattern| {
            present
                .iter()
                .filter(|path| !unknown.contains(path) && pattern.matches(path))
                .map(|path| (pattern.spelled().to_owned(), path.clone()))
        })
        .collect()
}

/// The list as rwv writes it: one entry per line.
pub(crate) fn array(list: &[String]) -> toml_edit::Value {
    let mut array = toml_edit::Array::new();
    for entry in list {
        let mut value = toml_edit::Value::from(entry.as_str());
        value.decor_mut().set_prefix("\n    ");
        array.push_formatted(value);
    }
    array.set_trailing("\n");
    array.set_trailing_comma(true);
    toml_edit::Value::Array(array)
}

/// `text` with its list replaced by `list`, one entry per line, or removed
/// when `list` is empty; `text` itself where the list already reads so.
pub fn written(text: &str, list: &[String]) -> String {
    let Ok(mut document) = text.parse::<toml_edit::DocumentMut>() else {
        return text.to_owned();
    };
    let current: Option<Vec<String>> = document.get(KEY).and_then(|item| {
        item.as_array().map(|array| {
            array
                .iter()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect()
        })
    });
    if current.as_deref().unwrap_or_default() == list {
        return text.to_owned();
    }
    if list.is_empty() {
        document.remove(KEY);
        return document.to_string();
    }
    let array = array(list);
    match document
        .get_mut(KEY)
        .and_then(toml_edit::Item::as_value_mut)
    {
        Some(value) => {
            let decor = value.decor().clone();
            *value = array;
            *value.decor_mut() = decor;
        }
        None => {
            document.insert(KEY, toml_edit::Item::Value(array));
        }
    }
    document.to_string()
}

/// The length of the quoted key `text` starts with, its quotes included.
fn quoted_len(text: &str) -> Option<usize> {
    let quote = text.chars().next()?;
    let mut escaped = false;
    for (at, c) in text.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' if quote == '"' => escaped = true,
            _ if c == quote => return Some(at + 1),
            _ => {}
        }
    }
    None
}
