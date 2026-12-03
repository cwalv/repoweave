//! Migration of what an earlier release wrote has one owner, `src/migrate/`.
//!
//! An arm someone writes into a verb carries no range and expires with
//! nothing, so the two ways one gets there are closed. No `unmigrated`
//! refusal is built outside the module, since each is made from what
//! `migrate::recognize` returns. And no string literal outside the module
//! speaks of state an earlier release wrote; the sites that still do are
//! counted per file in [`CEILINGS`], which a count may fall below and may not
//! rise above, so each migration moved into the module lowers its file's
//! ceiling and a new phrase fails here.

use crate::common;

use common::src_scan::production_lines;
use std::collections::BTreeMap;

const PHRASES: [&str; 4] = ["earlier release", "earlier rwv", "older release", "legacy"];

/// File, then the string literals of it that carry a phrase.
const CEILINGS: &[(&str, usize)] = &[
    ("check.rs", 8),
    ("diagnosis.rs", 11),
    ("known_schema.rs", 1),
    ("manifest.rs", 4),
    ("op_state.rs", 1),
    ("workweave.rs", 1),
];

/// The string literals of production text `code`, skipping comments and
/// character literals.
fn string_literals(code: &str) -> Vec<String> {
    let chars: Vec<char> = code.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '/' if chars.get(i + 1) == Some(&'/') => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '\'' => {
                let escaped = chars.get(i + 1) == Some(&'\\');
                let close = if escaped { i + 3 } else { i + 2 };
                if chars.get(close) == Some(&'\'') {
                    i = close + 1;
                } else {
                    i += 1;
                }
            }
            'r' if (i == 0 || !chars[i - 1].is_alphanumeric()) && {
                let mut j = i + 1;
                while chars.get(j) == Some(&'#') {
                    j += 1;
                }
                chars.get(j) == Some(&'"')
            } =>
            {
                let mut hashes = 0;
                let mut j = i + 1;
                while chars[j] == '#' {
                    hashes += 1;
                    j += 1;
                }
                let closing: Vec<char> = std::iter::once('"')
                    .chain(std::iter::repeat_n('#', hashes))
                    .collect();
                let start = j + 1;
                let mut k = start;
                while k + closing.len() <= chars.len() && chars[k..k + closing.len()] != closing[..]
                {
                    k += 1;
                }
                out.push(chars[start..k.min(chars.len())].iter().collect());
                i = k + closing.len();
            }
            '"' => {
                let mut text = String::new();
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' {
                        text.push(chars[i]);
                        i += 1;
                    }
                    if i < chars.len() {
                        text.push(chars[i]);
                        i += 1;
                    }
                }
                i += 1;
                out.push(text);
            }
            _ => i += 1,
        }
    }
    out
}

fn files_outside_the_module() -> BTreeMap<String, String> {
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    for line in production_lines() {
        if line.file == "migrate.rs" || line.file.starts_with("migrate/") {
            continue;
        }
        let text = files.entry(line.file).or_default();
        text.push_str(&line.text);
        text.push('\n');
    }
    files
}

fn phrased_literals(code: &str) -> usize {
    string_literals(code)
        .iter()
        .filter(|literal| {
            let lowered = literal.to_lowercase();
            PHRASES.iter().any(|phrase| lowered.contains(phrase))
        })
        .count()
}

#[test]
fn no_string_literal_outside_the_module_speaks_of_state_an_earlier_release_wrote() {
    let files = files_outside_the_module();
    assert!(
        files.len() > 100,
        "read {} files of src/; the scan is pointed at the wrong tree",
        files.len()
    );
    let mut over = Vec::new();
    for (file, code) in &files {
        let counted = phrased_literals(code);
        let ceiling = CEILINGS
            .iter()
            .find(|(name, _)| name == file)
            .map_or(0, |(_, ceiling)| *ceiling);
        if counted > ceiling {
            over.push(format!(
                "{file}: {counted} literals, at most {ceiling} allowed"
            ));
        }
    }
    assert!(
        over.is_empty(),
        "state an earlier release wrote is migrated, and spoken of, by src/migrate/ alone:\n  {}",
        over.join("\n  ")
    );
}

#[test]
fn the_ceilings_name_only_files_that_still_speak_of_it() {
    let files = files_outside_the_module();
    let stale: Vec<String> = CEILINGS
        .iter()
        .filter(|(file, ceiling)| {
            files
                .get(*file)
                .is_none_or(|code| phrased_literals(code) < *ceiling)
        })
        .map(|(file, ceiling)| format!("{file}: fewer than {ceiling} now; lower the ceiling"))
        .collect();
    assert!(stale.is_empty(), "{}", stale.join("\n"));
}

#[test]
fn the_scan_reads_a_phrase_in_a_literal_and_not_in_a_comment() {
    assert_eq!(
        phrased_literals("let a = \"an earlier release wrote it\";"),
        1
    );
    assert_eq!(
        phrased_literals("// an earlier release wrote it\nlet a = 1;"),
        0
    );
    assert_eq!(
        phrased_literals("let a = r#\"the Legacy shape\"#;\nlet b = '\"';"),
        1
    );
}

#[test]
fn no_unmigrated_refusal_is_built_outside_the_module() {
    let built = regex::Regex::new(
        r"(refusal|refusing|refuse!)\(\s*(crate::refusal::)?RefusalKind::Unmigrated\b",
    )
    .unwrap();
    let mut found = Vec::new();
    for (file, code) in files_outside_the_module() {
        for (n, text) in code.lines().enumerate() {
            if built.is_match(text) {
                found.push(format!("{file}:{}", n + 1));
            }
        }
    }
    assert!(
        found.is_empty(),
        "an `unmigrated` refusal is made from what `migrate::recognize` returns, \
         in src/migrate/ alone: {found:?}"
    );
}
