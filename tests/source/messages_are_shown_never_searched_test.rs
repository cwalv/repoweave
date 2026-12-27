//! Nothing in rwv picks a finding, a refusal or an error by its words.
//!
//! A message is written for a person, and its wording changes with every
//! improvement. What a caller has to tell apart travels as data: a kind, a
//! path, a variant.
//!
//! The scan starts wherever production code turns an error or a finding into
//! text: `to_string()` of a name an error goes by or of a `message` field,
//! `format!("{e:#}")` of such a name, and the `line()` and `says()` of a
//! finding. From there it follows the text through `let` bindings to the end
//! of the function, and into the functions of its file it is handed to. A chain that
//! matches a pattern against it or compares it is a finding of this test.
//!
//! Residue: an error bound to another name than those of [`ERRORS`], and a
//! text that travels in a struct field, inside a longer one or into another
//! file's function, are not followed.

use crate::common;
use crate::git_backend_reads_no_wording_test::{
    chain_from, close_of, compared, is_text, let_binding_holding, occurrences, parameter_receiving,
    reads_words, Site, Source,
};

use common::src_scan::{production_lines, SourceLine};
use std::collections::BTreeSet;
use std::ops::Range;

/// The names an error or a refusal is bound to.
const ERRORS: &[&str] = &[
    "e",
    "err",
    "error",
    "cause",
    "fault",
    "failure",
    "refused",
    "refusal",
    "annotated",
];

/// What renders a finding.
const RENDERS: &[&str] = &["line", "says"];

struct Allowed {
    file: &'static str,
    needle: &'static str,
    reason: &'static str,
}

const ALLOWED: &[Allowed] = &[
    Allowed {
        file: "manifest.rs",
        needle: "missing field `repositories`",
        reason: "the TOML reader says which field is missing in its message and nowhere else",
    },
    Allowed {
        file: "manifest.rs",
        needle: "cause.contains(says)",
        reason: "what a value's own reader refuses it for reaches the caller through serde, which \
                 keeps the message alone",
    },
];

fn sources_of(lines: &[SourceLine]) -> Vec<Source> {
    let files: BTreeSet<&str> = lines.iter().map(|line| line.file.as_str()).collect();
    let of = |file: &str| -> Vec<&SourceLine> {
        lines.iter().filter(|line| line.file == file).collect()
    };
    files
        .into_iter()
        .filter(|file| !file.ends_with("_tests.rs"))
        .map(|file| Source::of(file, &of(file)))
        .collect()
}

/// From the name to the closing brace of the function defined at `definition`.
fn extent(code: &[u8], definition: usize) -> Range<usize> {
    let open = (definition..code.len()).find(|&at| matches!(code[at], b'{' | b';'));
    match open {
        Some(open) if code[open] == b'{' => definition..close_of(code, open),
        _ => definition..definition,
    }
}

fn function_around(code: &[u8], at: usize) -> Range<usize> {
    let functions = occurrences(code, "fn").into_iter().rev();
    let mut around = functions.map(|definition| extent(code, definition));
    around
        .find(|extent| extent.contains(&at))
        .unwrap_or(at..code.len())
}

/// Every text of an error or a finding: where the expression starts and ends.
fn rendered(source: &Source) -> Vec<(usize, usize)> {
    let code = &source.code;
    let mut texts = Vec::new();
    let names = ERRORS.iter().chain(&["message"]);
    for name in names {
        for at in occurrences(code, name) {
            let after = at + name.len();
            if code[after..].starts_with(b".to_string()") {
                texts.push((at, after + ".to_string()".len()));
            }
        }
    }
    for name in RENDERS {
        for at in occurrences(code, name) {
            let after = at + name.len();
            if at > 0 && code[at - 1] == b'.' && code.get(after) == Some(&b'(') {
                texts.push((at, close_of(code, after)));
            }
        }
    }
    for at in occurrences(code, "format") {
        let open = at + "format!".len();
        let is_of_one = ERRORS.iter().any(|name| {
            [format!("(\"{{{name}}}\")"), format!("(\"{{{name}:#}}\")")]
                .iter()
                .any(|args| source.raw[open.min(code.len())..].starts_with(args.as_bytes()))
        });
        if is_of_one {
            texts.push((at, close_of(code, open)));
        }
    }
    let start_of = |(at, end)| {
        let part_of_it = |byte: &u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.');
        let before = code[..at].iter().rev().take_while(|byte| part_of_it(byte));
        (at - before.count(), end)
    };
    texts.into_iter().map(start_of).collect()
}

/// Where such a text is matched or compared.
fn searched(sources: &[Source]) -> Vec<Site> {
    let mut sites = Vec::new();
    let mut names: Vec<(&Source, Range<usize>, String)> = Vec::new();
    for source in sources {
        for (at, end) in rendered(source) {
            look_at(source, at, end, &mut names, &mut sites);
        }
    }
    let mut n = 0;
    while n < names.len() {
        let (source, within, name) = (names[n].0, names[n].1.clone(), names[n].2.clone());
        let code = &source.code;
        for at in occurrences(&code[within.clone()], &name) {
            let at = within.start + at;
            if is_text(code, at, name.len()) {
                look_at(source, at, at + name.len(), &mut names, &mut sites);
            }
        }
        n += 1;
    }
    sites.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
    sites.dedup_by(|a, b| a.file == b.file && a.line == b.line);
    sites
}

fn look_at<'a>(
    source: &'a Source,
    at: usize,
    end: usize,
    names: &mut Vec<(&'a Source, Range<usize>, String)>,
    sites: &mut Vec<Site>,
) {
    let code = &source.code;
    let (links, chain_end) = chain_from(code, at, end);
    if reads_words(&links) || compared(code, at, chain_end) {
        sites.push(source.site(at));
        return;
    }
    let mut add = |source: &'a Source, within: Range<usize>, name: String| {
        let is_new = names.iter().all(|(of, range, known)| {
            !std::ptr::eq(*of, source) || *range != within || *known != name
        });
        if is_new {
            names.push((source, within, name));
        }
    };
    let before = |at: usize| {
        let before = code[..at].iter().rev();
        before
            .copied()
            .find(|byte| !byte.is_ascii_whitespace() && *byte != b'&')
    };
    if before(at) == Some(b'=') {
        if let Some(name) = let_binding_holding(code, at) {
            add(source, at..function_around(code, at).end, name);
        }
    }
    let is_argument = matches!(before(at), Some(b'(' | b','));
    let here = std::slice::from_ref(source);
    if let Some(received) = parameter_receiving(here, code, at).filter(|_| is_argument) {
        let within = extent(&received.source.code, received.definition);
        add(received.source, within, received.name);
    }
}

fn is_allowed(site: &Site) -> bool {
    let mut allowed = ALLOWED.iter();
    allowed.any(|a| a.file == site.file && site.text.contains(a.needle) && !a.reason.is_empty())
}

#[test]
fn no_message_is_searched_for_what_it_says() {
    let sources = sources_of(&production_lines());
    assert!(
        sources
            .iter()
            .map(|source| rendered(source).len())
            .sum::<usize>()
            > 100,
        "the scan finds the texts"
    );
    let sites = searched(&sources).into_iter();
    let sites: Vec<String> = sites
        .filter(|site| !is_allowed(site))
        .map(|site| format!("src/{}:{}: {}", site.file, site.line, site.text))
        .collect();
    assert!(
        sites.is_empty(),
        "these sites pick something by the words of a message, which change whenever \
         the wording improves. Carry what they look for as data: a kind, a path, a \
         variant:\n{}",
        sites.join("\n")
    );
}

#[test]
fn every_allowance_still_names_a_site() {
    let sites = searched(&sources_of(&production_lines()));
    for allowance in ALLOWED {
        let mut sites = sites.iter();
        assert!(
            sites.any(|s| s.file == allowance.file && s.text.contains(allowance.needle)),
            "{}: {:?} reads nothing any more; remove the allowance",
            allowance.file,
            allowance.needle
        );
    }
}

fn searched_in(code: &str) -> Vec<usize> {
    let lines = code.lines().enumerate().map(|(i, text)| SourceLine {
        file: "a.rs".to_owned(),
        line: i + 1,
        text: text.to_owned(),
    });
    let lines: Vec<SourceLine> = lines.collect();
    let sites = searched(&sources_of(&lines));
    sites.into_iter().map(|site| site.line).collect()
}

#[test]
fn each_shape_of_searching_a_message_is_seen() {
    let code = r##"fn site(issue: &Issue) {
    if issue.message.to_string().contains("Cargo.toml") {}
    if format!("{e:#}").contains("missing") {}
    let said = err.to_string();
    if said.starts_with("no such") {}
    if issue.line() == "x" {}
    let part = left.says(root);
    is_of("x", &part);
    match_it(&format!("{e}"));
}
fn is_of(file: &str, message: &str) -> bool {
    message.ends_with(file)
}
fn match_it(text: &str) -> bool {
    let first = text.lines().next();
    first == Some("x")
}
"##;
    assert_eq!(searched_in(code), [2, 3, 5, 6, 12, 16]);
}

#[test]
fn showing_or_carrying_a_message_is_not_searching_it() {
    let code = r##"fn site(issue: &Issue) {
    eprintln!("{}", issue.line());
    let said = format!("{e:#}");
    report.push(said);
    return Err(anyhow!("{e:#}"));
}
fn another(said: &str) {
    if said.contains("x") {}
    if commit.message.starts_with("lock: ") {}
    let line = text.lines().next();
    if line == Some("x") {}
}
"##;
    assert_eq!(searched_in(code), Vec::<usize>::new());
}
