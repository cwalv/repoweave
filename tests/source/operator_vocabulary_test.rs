//! The copies rwv keeps are restore points, and where an operation started is
//! its starting state: no operator surface prints `rwv backup` or `savepoint`.
//!
//! The surfaces are the string literals and doc comments of `src/` (which become
//! help, refusals, findings and schema descriptions), the published pages of
//! `docs/SUMMARY.md`, the generated reference under `docs/reference/`, and the
//! `README.md`. Code names, the `refs/rwv/` namespace, and pause-point names are
//! not surfaces and are not read.

use std::path::{Path, PathBuf};

/// String literals that are internal names rather than text an operator reads.
const INTERNAL_NAMES: &[&str] = &[
    "op-savepoint-taken",
    "ref-savepoint-filed",
    "doctor-savepoints-listed",
];

fn crate_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files_under(&path, out);
        } else {
            out.push(path);
        }
    }
}

/// The text of each string literal and doc comment in `src`, with its line.
fn surfaces_of(src: &str) -> Vec<(usize, String)> {
    let bytes: Vec<char> = src.chars().collect();
    let mut found = Vec::new();
    let mut i = 0;
    let mut line = 1;
    while i < bytes.len() {
        let c = bytes[i];
        if c == '\n' {
            line += 1;
            i += 1;
        } else if c == '/' && bytes.get(i + 1) == Some(&'/') {
            let end = bytes[i..]
                .iter()
                .position(|&x| x == '\n')
                .map_or(bytes.len(), |p| i + p);
            let text: String = bytes[i..end].iter().collect();
            if text.starts_with("///") || text.starts_with("//!") {
                found.push((line, text));
            }
            i = end;
        } else if c == '/' && bytes.get(i + 1) == Some(&'*') {
            let mut j = i + 2;
            while j + 1 < bytes.len() && !(bytes[j] == '*' && bytes[j + 1] == '/') {
                if bytes[j] == '\n' {
                    line += 1;
                }
                j += 1;
            }
            i = j + 2;
        } else if c == 'r' && matches!(bytes.get(i + 1), Some('"') | Some('#')) {
            let mut j = i + 1;
            let mut hashes = 0;
            while bytes.get(j) == Some(&'#') {
                hashes += 1;
                j += 1;
            }
            if bytes.get(j) != Some(&'"') {
                i += 1;
                continue;
            }
            let start = j + 1;
            let mut k = start;
            while k < bytes.len() {
                if bytes[k] == '"' && (1..=hashes).all(|h| bytes.get(k + h) == Some(&'#')) {
                    break;
                }
                k += 1;
            }
            let text: String = bytes[start..k.min(bytes.len())].iter().collect();
            found.push((line, text.clone()));
            line += text.matches('\n').count();
            i = k + 1 + hashes;
        } else if c == '"' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] != '"' {
                j += if bytes[j] == '\\' { 2 } else { 1 };
            }
            let text: String = bytes[i + 1..j.min(bytes.len())].iter().collect();
            found.push((line, text.clone()));
            line += text.matches('\n').count();
            i = j + 1;
        } else if c == '\'' {
            let rest: String = bytes[i..(i + 6).min(bytes.len())].iter().collect();
            if rest.starts_with("'\\") {
                i += rest.find('\'').map_or(1, |_| 4);
            } else if bytes.get(i + 2) == Some(&'\'') {
                i += 3;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    found
}

/// Code names the text mentions are not prose: `SavepointKey`, `file_savepoints`,
/// and the `{savepoint}` of a format string.
fn without_code_names(text: &str) -> String {
    let mut kept = String::new();
    for word in text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '{' || c == '}')) {
        let code_name = word.contains("Savepoint")
            || (word.contains('_') && word.to_lowercase().contains("savepoint"))
            || word == "{savepoint}";
        if !code_name {
            kept.push_str(word);
        }
        kept.push(' ');
    }
    kept
}

/// The upgrade guide's table of renamed names: each row's first cell is the
/// name as an earlier release spelled it, which is what the table is for.
const RENAMES: &str = "## Names a machine consumer reads";

/// The one sentence that names the removed verb, so a page can say rwv has none.
const REDIRECT: &str = "There is no `rwv backup`: that verb is `rwv restore-point`.";

fn forbidden_in(text: &str) -> Option<&'static str> {
    let text = text.replace(REDIRECT, "");
    if text.to_lowercase().contains("rwv backup") {
        return Some("rwv backup");
    }
    without_code_names(&text)
        .to_lowercase()
        .contains("savepoint")
        .then_some("savepoint")
}

#[test]
fn no_string_or_doc_comment_in_src_says_rwv_backup_or_savepoint() {
    let mut files = Vec::new();
    rust_files(&crate_root().join("src"), &mut files);
    let mut found = Vec::new();
    for file in files {
        let src = std::fs::read_to_string(&file).unwrap();
        for (line, text) in surfaces_of(&src) {
            let internal = INTERNAL_NAMES.iter().any(|name| text == *name)
                || text.contains("reap-orphaned-savepoints");
            if internal {
                continue;
            }
            if let Some(word) = forbidden_in(&text) {
                found.push(format!(
                    "{}:{line}: `{word}` in {}",
                    file.strip_prefix(crate_root()).unwrap().display(),
                    text.trim()
                ));
            }
        }
    }
    assert!(
        found.is_empty(),
        "operator text names:\n{}",
        found.join("\n")
    );
}

#[test]
fn no_published_page_or_generated_reference_says_rwv_backup_or_savepoint() {
    let root = crate_root();
    let mut files = vec![root.join("README.md")];
    let summary = std::fs::read_to_string(root.join("docs/SUMMARY.md")).unwrap();
    for link in summary.split("](").skip(1) {
        let target = link.split(')').next().unwrap().split('#').next().unwrap();
        if target.ends_with(".md") {
            files.push(root.join("docs").join(target.trim_start_matches("./")));
        }
    }
    files_under(&root.join("docs/reference"), &mut files);
    let mut found = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let mut renames = false;
        for (n, line) in text.lines().enumerate() {
            if line.starts_with("## ") {
                renames = line == RENAMES;
            }
            let said = if renames && line.starts_with('|') {
                line.splitn(3, '|').nth(2).unwrap_or_default()
            } else {
                line
            };
            if let Some(word) = forbidden_in(said) {
                found.push(format!(
                    "{}:{}: `{word}` in {}",
                    file.strip_prefix(&root).unwrap().display(),
                    n + 1,
                    line.trim()
                ));
            }
        }
    }
    assert!(
        found.is_empty(),
        "operator pages name:\n{}",
        found.join("\n")
    );
}

/// Every property name and every `enum` or `const` token in `value`, with
/// the path that reaches it.
fn wire_words(value: &serde_json::Value, at: &str, out: &mut Vec<(String, String)>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, inner) in map {
                let here = format!("{at}/{key}");
                if key == "properties" {
                    if let serde_json::Value::Object(props) = inner {
                        out.extend(props.keys().map(|name| (here.clone(), name.clone())));
                    }
                }
                if key == "enum" || key == "const" {
                    let tokens = match inner {
                        serde_json::Value::Array(items) => items.iter().collect(),
                        one => vec![one],
                    };
                    out.extend(
                        tokens
                            .into_iter()
                            .filter_map(|t| t.as_str())
                            .map(|t| (here.clone(), t.to_owned())),
                    );
                }
                wire_words(inner, &here, out);
            }
        }
        serde_json::Value::Array(items) => {
            for (n, item) in items.iter().enumerate() {
                wire_words(item, &format!("{at}/{n}"), out);
            }
        }
        _ => {}
    }
}

/// A `--json` field or token names a restore point as one: no schema key,
/// finding kind or other wire token says `backup`.
#[test]
fn no_json_key_or_token_says_backup() {
    let mut files = Vec::new();
    files_under(&crate_root().join("docs/reference/schemas"), &mut files);
    let mut found = Vec::new();
    for file in files
        .iter()
        .filter(|f| f.extension().is_some_and(|e| e == "json"))
    {
        let schema: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        let mut words = Vec::new();
        wire_words(&schema, "", &mut words);
        for (at, word) in words {
            if word.to_lowercase().contains("backup") {
                found.push(format!(
                    "{}{at}: `{word}`",
                    file.strip_prefix(crate_root()).unwrap().display()
                ));
            }
        }
    }
    assert!(
        found.is_empty(),
        "wire words name a restore point as a backup:\n{}",
        found.join("\n")
    );
}
