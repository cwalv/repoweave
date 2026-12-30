//! Every Rust item a maintainer page names still exists.
//!
//! The maintainer pages (`ARCHITECTURE.md` and `docs/internals/*.md`) cite
//! code by name, and a deleted method left cited there reads as the design.
//! A backticked token counts as a Rust item when it is a path (`Vcs::open`,
//! `crate::views::Views`), a type-shaped name with two or more humps
//! (`CheckoutView`), or a call (`release_records_in()`). A path naming a
//! method of a trait (`Vcs::open`) must name one that trait declares;
//! any other item must appear as a word in the crate's Rust sources.

use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Names a page may cite that are not this crate's items.
const NOT_ITEMS: &[(&str, &str, &str)] = &[
    (
        "docs/internals/casefold-filesystem.md",
        "ChAtLy",
        "a file name as a case-insensitive filesystem returns it",
    ),
    (
        "docs/internals/code-style.md",
        "unwrap_or_default()",
        "the standard library's method",
    ),
    (
        "docs/internals/state.md",
        "FlushFileBuffers",
        "the Windows call that the standard library's sync_all makes",
    ),
    (
        "docs/internals/path-url-mapping.md",
        "CreateArgs",
        "the design the page compares against and did not build",
    ),
];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The source probes are left out: they name deleted items on purpose, to
/// prove they stay deleted.
fn rust_sources(dir: &Path, out: &mut String) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path == root().join("tests/source") {
            continue;
        }
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push_str(&std::fs::read_to_string(&path).unwrap());
            out.push('\n');
        }
    }
}

struct Sources {
    words: BTreeSet<String>,
    functions: BTreeSet<String>,
    traits: BTreeMap<String, String>,
}

impl Sources {
    fn of(text: &str) -> Self {
        let words = Regex::new(r"[A-Za-z_][A-Za-z0-9_]*")
            .unwrap()
            .find_iter(text)
            .map(|m| m.as_str().to_owned())
            .collect();
        let functions = Regex::new(r"\bfn (\w+)")
            .unwrap()
            .captures_iter(text)
            .map(|f| f[1].to_owned())
            .collect();
        let mut traits: BTreeMap<String, String> = BTreeMap::new();
        let opening = Regex::new(r"pub(?:\([a-z]+\))? trait (\w+)[^{;]*\{").unwrap();
        for found in opening.captures_iter(text) {
            let start = found.get(0).unwrap().end();
            let mut depth = 1;
            let mut end = start;
            for (at, c) in text[start..].char_indices() {
                match c {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    end = start + at;
                    break;
                }
            }
            traits
                .entry(found[1].to_owned())
                .or_default()
                .push_str(&text[start..end]);
        }
        Self {
            words,
            functions,
            traits,
        }
    }

    fn crate_sources() -> Self {
        let mut text = String::new();
        for dir in ["src", "model/src", "tests", "examples"] {
            rust_sources(&root().join(dir), &mut text);
        }
        Self::of(&text)
    }

    fn holds(&self, token: &str) -> bool {
        let path = token.trim_end_matches("()");
        if path.contains("::") {
            let segments: Vec<&str> = path.split("::").collect();
            let (member, owner) = (segments[segments.len() - 1], segments[segments.len() - 2]);
            let method = member.starts_with(|c: char| c.is_ascii_lowercase());
            if let (true, Some(body)) = (method, self.traits.get(owner)) {
                return Regex::new(&format!(r"\bfn {member}\b"))
                    .unwrap()
                    .is_match(body);
            }
            return segments
                .iter()
                .filter(|s| !matches!(**s, "crate" | "self" | "super"))
                .all(|s| self.words.contains(*s));
        }
        if token.ends_with("()") {
            return self.functions.contains(path);
        }
        self.words.contains(path)
    }
}

/// Each `(line, token)` of `page` that names a Rust item the sources lack.
fn unresolved(page: &str, sources: &Sources) -> Vec<(usize, String)> {
    let backticked = Regex::new(r"`([^`\n]+)`").unwrap();
    let path = Regex::new(r"^(?:[A-Za-z_]\w*::)+[A-Za-z_]\w*(?:\(\))?$").unwrap();
    let humped = Regex::new(r"^[A-Z][a-z0-9]+(?:[A-Z][a-z0-9]*)+$").unwrap();
    let call = Regex::new(r"^[a-z_][a-z0-9_]*\(\)$").unwrap();
    let mut fenced = false;
    let mut found = Vec::new();
    for (n, line) in page.lines().enumerate() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        for cited in backticked.captures_iter(line) {
            let token = cited[1].trim();
            let item = path.is_match(token) || humped.is_match(token) || call.is_match(token);
            if item && !sources.holds(token) {
                found.push((n + 1, token.to_owned()));
            }
        }
    }
    found
}

fn tier_two_pages() -> Vec<PathBuf> {
    let mut pages = vec![root().join("ARCHITECTURE.md")];
    let mut internals: Vec<PathBuf> = std::fs::read_dir(root().join("docs/internals"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .collect();
    internals.sort();
    pages.extend(internals);
    pages
}

#[test]
fn every_rust_item_a_maintainer_page_names_still_exists() {
    let sources = Sources::crate_sources();
    let mut stale = Vec::new();
    let mut excused = BTreeSet::new();
    for page in tier_two_pages() {
        let rel = page
            .strip_prefix(root())
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let text = std::fs::read_to_string(&page).unwrap();
        for (line, token) in unresolved(&text, &sources) {
            match NOT_ITEMS.iter().find(|(p, t, _)| *p == rel && *t == token) {
                Some(entry) => {
                    excused.insert(*entry);
                }
                None => stale.push(format!("{rel}:{line}: `{token}`")),
            }
        }
    }
    assert!(
        stale.is_empty(),
        "maintainer pages name items the sources no longer hold; say what holds now, \
         or add the name to NOT_ITEMS with why it is not this crate's item:\n  {}",
        stale.join("\n  ")
    );
    let unused: Vec<_> = NOT_ITEMS
        .iter()
        .filter(|entry| !excused.contains(*entry))
        .map(|(p, t, _)| format!("{p}: `{t}`"))
        .collect();
    assert!(
        unused.is_empty(),
        "NOT_ITEMS excuses names no page cites unresolved any more:\n  {}",
        unused.join("\n  ")
    );
}

#[test]
fn a_page_naming_a_deleted_method_or_type_is_caught_and_one_naming_live_items_is_not() {
    let sources = Sources::of(
        "pub trait Vcs {\n    fn open(&self);\n}\npub struct CheckoutView;\nfn release_records_in() {}\n",
    );
    let stale = "A move takes an observation witness (`AttachedRef`) that only\n\
                 `Vcs::head_attachment` constructs; `verify_attachment()` re-observes.\n";
    assert_eq!(
        unresolved(stale, &sources),
        vec![
            (1, "AttachedRef".to_owned()),
            (2, "Vcs::head_attachment".to_owned()),
            (2, "verify_attachment()".to_owned()),
        ]
    );
    let live = "`Vcs::open` reads a `CheckoutView`; `release_records_in()` ends it.\n\
                ```rust\nfn gone(a: AttachedRef) {}\n```\n";
    assert_eq!(unresolved(live, &sources), Vec::new());
}
