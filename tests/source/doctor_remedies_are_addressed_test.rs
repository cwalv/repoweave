//! Every `rwv` line doctor's text report prints is built for the workspace it
//! acts on, never written out as a bare literal.
//!
//! A bare `rwv update` in a finding's text runs wherever the operator typed
//! `rwv doctor --all`, which for another workspace's finding is the wrong one.
//! The builders (`Remedy::line`, `Remedy::doctor`, `workspace::rwv_line`,
//! `rwv_line_for`) add `-C <workspace>` where the typing place differs; a
//! literal cannot.
//!
//! The scan reads every string literal of each remedy-building scope, with
//! `\`-continued lines joined, and reports `rwv ` followed by one of the CLI's
//! verbs, by a `{` placeholder, or by the end of the literal (a command split
//! across format arguments). Prose naming rwv itself ("rwv does not rename")
//! passes, as does `rwv -C {}`, which is addressed by hand.
//!
//! The scan reads `src/` only, through `src_scan`, which drops comment lines
//! and `#[cfg(test)]` items; the planted lines below are outside it.
//!
//! Each scope carries its own floor on the builder calls it holds, so one scope
//! going blind (renamed, moved, emptied) fails here rather than reading clean
//! beside the others.
//!
//! Residue: pre-built lines a finding carries from collection (an unreadable
//! holder's `line`, a migration's description) are built outside these scopes
//! and are each addressed by hand to the primary where they name a workspace.

use clap::CommandFactory;
use repoweave::cli::Cli;

use crate::common;
use common::src_scan::{body_of, production_lines, SourceLine};

/// A remedy-building scope: where it is, and the fewest builder calls it holds.
struct Scope {
    file: &'static str,
    item: Item,
    builders: &'static [&'static str],
    floor: usize,
}

enum Item {
    TopLevelFn(&'static str),
    /// An indented `fn` whose signature line holds this text.
    Method(&'static str),
    WholeFile,
}

const SCOPES: &[Scope] = &[
    Scope {
        file: "check.rs",
        item: Item::Method("pub fn into_text_issue("),
        builders: &[".line(", ".doctor("],
        floor: 53,
    },
    Scope {
        file: "check.rs",
        item: Item::Method("fn issue(self, n: usize"),
        builders: &[".line(", ".doctor("],
        floor: 3,
    },
    Scope {
        file: "check.rs",
        item: Item::TopLevelFn("finishing_verbs"),
        builders: &["rwv("],
        floor: 11,
    },
    Scope {
        file: "check.rs",
        item: Item::TopLevelFn("with_abandon"),
        builders: &["rwv_line_for("],
        floor: 1,
    },
    Scope {
        file: "check.rs",
        item: Item::TopLevelFn("settle_duplicate_name"),
        builders: &["rwv_line("],
        floor: 1,
    },
    Scope {
        file: "consent_lines.rs",
        item: Item::WholeFile,
        builders: &["rwv_line"],
        floor: 5,
    },
];

fn method_body(lines: &[SourceLine], file: &str, signature: &str) -> Vec<SourceLine> {
    let in_file: Vec<&SourceLine> = lines.iter().filter(|l| l.file == file).collect();
    let Some(start) = in_file.iter().position(|l| l.text.contains(signature)) else {
        return Vec::new();
    };
    let indent: String = in_file[start]
        .text
        .chars()
        .take_while(|c| *c == ' ')
        .collect();
    let close = format!("{indent}}}");
    let mut body = Vec::new();
    for line in &in_file[start..] {
        body.push((*line).clone());
        if line.text == close {
            break;
        }
    }
    body
}

fn scope_lines(lines: &[SourceLine], scope: &Scope) -> Vec<SourceLine> {
    match scope.item {
        Item::TopLevelFn(name) => body_of(lines, scope.file, name),
        Item::Method(signature) => method_body(lines, scope.file, signature),
        Item::WholeFile => lines
            .iter()
            .filter(|l| l.file == scope.file)
            .cloned()
            .collect(),
    }
}

/// The contents of every string literal in `source`, escapes read and
/// `\`-newline continuations joined as the compiler joins them.
fn string_literals(source: &str) -> Vec<String> {
    let chars: Vec<char> = source.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\'' if chars.get(i + 2) == Some(&'\'') => i += 3,
            '\'' if chars.get(i + 1) == Some(&'\\') && chars.get(i + 3) == Some(&'\'') => i += 4,
            'r' if matches!(chars.get(i + 1), Some('"') | Some('#'))
                && (i == 0 || !chars[i - 1].is_alphanumeric() && chars[i - 1] != '_') =>
            {
                let hashes = chars[i + 1..].iter().take_while(|c| **c == '#').count();
                let open = i + 1 + hashes;
                if chars.get(open) != Some(&'"') {
                    i += 1;
                    continue;
                }
                let closing: String = std::iter::once('"')
                    .chain(std::iter::repeat_n('#', hashes))
                    .collect();
                let rest: String = chars[open + 1..].iter().collect();
                let end = rest.find(&closing).unwrap_or(rest.len());
                out.push(rest[..end].to_owned());
                i = open + 1 + rest[..end].chars().count() + closing.chars().count();
            }
            '"' => {
                let mut literal = String::new();
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' {
                        match chars.get(i + 1) {
                            Some('\n') => {
                                i += 2;
                                while i < chars.len() && chars[i].is_whitespace() {
                                    i += 1;
                                }
                                continue;
                            }
                            Some('n') => literal.push('\n'),
                            Some(other) => literal.push(*other),
                            None => {}
                        }
                        i += 2;
                    } else {
                        literal.push(chars[i]);
                        i += 1;
                    }
                }
                out.push(literal);
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

fn verbs() -> Vec<String> {
    Cli::command()
        .get_subcommands()
        .flat_map(|sub| {
            std::iter::once(sub.get_name().to_owned())
                .chain(sub.get_all_aliases().map(str::to_owned))
        })
        .collect()
}

/// The bare `rwv` command lines `literal` spells.
fn bare_lines(literal: &str, verbs: &[String]) -> Vec<String> {
    literal
        .match_indices("rwv ")
        .filter(|(at, _)| {
            literal[..*at]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric() && c != '-' && c != '_')
        })
        .filter_map(|(at, _)| {
            let rest = &literal[at + 4..];
            let word: String = rest
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || *c == '-')
                .collect();
            let bare = rest.is_empty()
                || rest.starts_with('{')
                || (!word.is_empty() && verbs.contains(&word));
            bare.then(|| literal[at..].chars().take(40).collect())
        })
        .collect()
}

fn scope_text(lines: &[SourceLine]) -> String {
    lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn each_scope_is_read_and_holds_its_builders() {
    let lines = production_lines();
    for scope in SCOPES {
        let body = scope_lines(&lines, scope);
        let text = scope_text(&body);
        let calls: usize = scope
            .builders
            .iter()
            .map(|builder| text.matches(builder).count())
            .sum();
        assert!(
            calls >= scope.floor,
            "{} `{}` holds {calls} `{:?}` call(s), below its floor of {}: the scan of this \
             scope no longer reads what builds its remedies",
            scope.file,
            match scope.item {
                Item::TopLevelFn(name) => name,
                Item::Method(signature) => signature,
                Item::WholeFile => "(whole file)",
            },
            scope.builders,
            scope.floor
        );
    }
}

#[test]
fn no_remedy_scope_spells_a_bare_rwv_line() {
    let lines = production_lines();
    let verbs = verbs();
    let mut found = Vec::new();
    for scope in SCOPES {
        let body = scope_lines(&lines, scope);
        let first = body.first().map(SourceLine::site).unwrap_or_default();
        for literal in string_literals(&scope_text(&body)) {
            for bare in bare_lines(&literal, &verbs) {
                found.push(format!("{first}: {bare:?}"));
            }
        }
    }
    assert!(
        found.is_empty(),
        "these remedy scopes spell an `rwv` line as a literal, which runs wherever the \
         operator typed rather than in the workspace the finding is about; build it with \
         `Remedy::line` or `workspace::rwv_line`:\n{}",
        found.join("\n")
    );
}

#[test]
fn a_planted_bare_line_is_what_this_reports() {
    let verbs = verbs();
    let source = [
        "format!(\"`rwv update` moves it\")",
        "format!(\"run `rwv \\\n             doctor --fix` to prune\")",
        "format!(\"`rwv {}`\", \"update\")",
        "concat!(\"rwv \", \"lock --commit\")",
        "r#\"`rwv member remove x`\"#",
    ]
    .join("\n");
    let reported: Vec<String> = string_literals(&source)
        .iter()
        .flat_map(|literal| bare_lines(literal, &verbs))
        .collect();
    assert_eq!(reported.len(), 5, "{reported:?}");

    let prose = [
        "format!(\"rwv does not rename a live workweave\")",
        "format!(\"`{}` moves it\", rwv.line(\"update\"))",
        "format!(\"rwv -C {} abort\", ws)",
        "format!(\"an rwv operation, {verb}, is stopped\")",
        "let c = '\"'; format!(\"{c}\")",
    ]
    .join("\n");
    let reported: Vec<String> = string_literals(&prose)
        .iter()
        .flat_map(|literal| bare_lines(literal, &verbs))
        .collect();
    assert!(reported.is_empty(), "{reported:?}");
}
