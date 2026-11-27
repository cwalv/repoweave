//! No advice rwv prints sends the operator to edit `rwv.toml` by hand: every
//! change to it has a verb, and the advice names the verb.
//!
//! The scan reads the production text of `src/`, joining a string literal's
//! continued lines, for the shapes such advice takes: an imperative edit of the
//! file, a respelling, a change made by hand, or a key set, added or removed in
//! or from it. A site may keep one only where no verb is the change: resolving
//! the text a stopped merge left, which is the conflict's own resolution, and
//! the refusal of a table older than the releases rwv migrates from. A verb
//! read as a noun ("the set derived from") is not advice. Each
//! allowed site is named with that reason, and an allowance nothing matches
//! any more fails, so the list shrinks with the tree.

use crate::common;
use common::src_scan::production_lines;

const SHAPES: &[&str] = &[
    r"(?i)\bedit `?rwv\.toml",
    r"(?i)\brespell\b",
    r"(?i)`?rwv\.toml`? by hand",
    r#"(?i)\b(via|opt[a-z ]*|set|add|remove|delete|change|declare)\b[^\n"]{0,50}\b(in|to|from) `?rwv\.toml"#,
];

/// `(file, phrase)`: where advice may name a hand edit, and why.
const ALLOWED: &[(&str, &str, &str)] = &[
    (
        "manifest_conflict.rs",
        "edit rwv.toml into what you mean, then mark",
        "resolving the text a stopped merge left; --keep is the verb for a value",
    ),
    (
        "manifest_conflict.rs",
        "edit rwv.toml into what you mean and mark",
        "resolving the text a stopped merge left; --keep is the verb for a value",
    ),
    (
        "manifest_conflict.rs",
        "edit rwv.toml into what you mean, then take",
        "resolving the text a stopped merge left; --keep is the verb for a value",
    ),
    (
        "diagnosis.rs",
        "edit rwv.toml until it parses, then mark",
        "resolving the text a stopped merge left; abort is the other choice",
    ),
    (
        "manifest.rs",
        "delete the `[lock]` table from rwv.toml",
        "a table retired before the oldest release rwv migrates from",
    ),
];

#[test]
fn no_advice_sends_the_operator_to_edit_rwv_toml() {
    let shapes: Vec<regex::Regex> = SHAPES
        .iter()
        .map(|s| regex::Regex::new(s).unwrap())
        .collect();
    let mut files: Vec<(String, String)> = Vec::new();
    for line in production_lines() {
        if line.file.starts_with("bin/") {
            continue;
        }
        match files.last_mut() {
            Some((file, text)) if *file == line.file => {
                text.push('\n');
                text.push_str(&line.text);
            }
            _ => files.push((line.file.clone(), line.text.clone())),
        }
    }
    let continued = regex::Regex::new(r"\\\n\s*").unwrap();
    let mut found = Vec::new();
    let mut used = vec![false; ALLOWED.len()];
    for (file, text) in &files {
        let joined = continued.replace_all(text, " ");
        for shape in &shapes {
            for hit in shape.find_iter(&joined) {
                if joined[..hit.start()].ends_with("the ") {
                    continue;
                }
                let start = joined.floor_char_boundary(hit.start().saturating_sub(60));
                let end = joined.ceil_char_boundary((hit.end() + 60).min(joined.len()));
                let window = &joined[start..end];
                match ALLOWED
                    .iter()
                    .position(|(at, phrase, _)| file.ends_with(at) && window.contains(phrase))
                {
                    Some(i) => used[i] = true,
                    None => found.push(format!("{file}: {}", hit.as_str())),
                }
            }
        }
    }
    assert!(
        found.is_empty(),
        "advice that sends the operator to edit rwv.toml; name the verb that makes the \
         change instead:\n{found:#?}"
    );
    let stale: Vec<&str> = ALLOWED
        .iter()
        .zip(&used)
        .filter(|(_, used)| !**used)
        .map(|((_, phrase, _), _)| *phrase)
        .collect();
    assert!(
        stale.is_empty(),
        "allowances nothing matches any more: {stale:?}"
    );
}
