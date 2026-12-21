//! The weave enclosing a path is found by one walk: `enclosing_weaves` in
//! `workspace.rs`. A weave root is a directory holding `projects/`, which
//! `is_workspace_root` answers; this scan reports any other upward walk that
//! applies that rule, so a change to how the enclosing weave is found has one
//! place to go.
//!
//! A walk is an expression starting at an `ancestors()` call, read forward to
//! the end of its statement: the first `;` outside any bracket, the close of
//! the bracket that encloses it, or the close of a block it opens (a `for`
//! loop's body, an `if let`'s). It applies the rule where that span calls
//! `is_workspace_root`, or spells the rule out as `projects_dir(…).is_dir()` or
//! `join(PROJECTS_DIR).is_dir()`, with `"projects"` written for the constant
//! or not. Other string and char literals and comments in the span are
//! skipped.
//!
//! It reads `src/` and `tests/`: a test helper that walks to the enclosing
//! weave goes through the same function, so a test and the code it tests
//! cannot disagree about which weave holds a path.
//!
//! Residue, for anyone extending this. A walk spelled as a loop over
//! `parent()` is not an `ancestors()` call and is not seen; neither is one that
//! reaches the rule through a helper whose name is not one of the needles, or a
//! walk whose iterator is bound to a variable and consumed in a later
//! statement. Over-reach runs the other way: an `if let` whose condition walks
//! and whose body calls the rule for some other path is reported. In `src/` it
//! inherits `src_scan`'s filters: `#[cfg(test)]` items are not read, so a unit
//! test module's own walks are out of scope.

use crate::common;

use common::src_scan::{body_of, production_lines, SourceLine};
use std::path::{Path, PathBuf};

const OWNER_FILE: &str = "workspace.rs";
const OWNER_FN: &str = "enclosing_weaves";

#[derive(Debug)]
struct Walk {
    file: String,
    line: usize,
    applies_rule: bool,
}

fn walks(lines: &[SourceLine]) -> Vec<Walk> {
    let mut files: Vec<&str> = Vec::new();
    for line in lines {
        if !files.contains(&line.file.as_str()) {
            files.push(&line.file);
        }
    }
    let mut out = Vec::new();
    for file in files {
        let of_file: Vec<&SourceLine> = lines.iter().filter(|l| l.file == file).collect();
        let text: String = of_file.iter().map(|l| format!("{}\n", l.text)).collect();
        let code = code_only(&text);
        let mut line_starts = vec![0];
        line_starts.extend(code.match_indices('\n').map(|(at, _)| at + 1));
        for (at, _) in code.match_indices("ancestors()") {
            let span = statement_from(&code[at..]);
            let index = line_starts.partition_point(|start| *start <= at) - 1;
            out.push(Walk {
                file: file.to_string(),
                line: of_file[index].line,
                applies_rule: applies_rule(span),
            });
        }
    }
    out
}

const PROJECTS_LITERAL: [char; 10] = ['"', 'p', 'r', 'o', 'j', 'e', 'c', 't', 's', '"'];

/// `text` with every string literal, char literal and comment blanked to
/// spaces, line breaks kept, so line numbers still match. The literal
/// `"projects"` is read as `PROJECTS_DIR`, the name it spells.
fn code_only(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let blank = |out: &mut String, c: char| out.push(if c == '\n' { '\n' } else { ' ' });
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c == '/' && next == Some('/') {
            while i < chars.len() && chars[i] != '\n' {
                blank(&mut out, chars[i]);
                i += 1;
            }
        } else if c == '/' && next == Some('*') {
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                blank(&mut out, chars[i]);
                i += 1;
            }
            for _ in 0..2.min(chars.len() - i) {
                blank(&mut out, chars[i]);
                i += 1;
            }
        } else if c == 'r' && matches!(next, Some('"') | Some('#')) && !ident_before(&chars, i) {
            let hashes = chars[i + 1..].iter().take_while(|c| **c == '#').count();
            if chars.get(i + 1 + hashes) != Some(&'"') {
                out.push(c);
                i += 1;
                continue;
            }
            let close: String = std::iter::once('"')
                .chain(std::iter::repeat_n('#', hashes))
                .collect();
            let body_start = i + 2 + hashes;
            let rest: String = chars[body_start..].iter().collect();
            let end = body_start
                + rest
                    .find(&close)
                    .map_or(chars.len() - body_start, |at| rest[..at].chars().count())
                + close.chars().count();
            while i < end.min(chars.len()) {
                blank(&mut out, chars[i]);
                i += 1;
            }
        } else if chars[i..].starts_with(&PROJECTS_LITERAL) {
            out.push_str("PROJECTS_DIR");
            i += PROJECTS_LITERAL.len();
        } else if c == '"' {
            blank(&mut out, c);
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\\' {
                    blank(&mut out, chars[i]);
                    i += 1;
                }
                if i < chars.len() {
                    blank(&mut out, chars[i]);
                    i += 1;
                }
            }
            if i < chars.len() {
                blank(&mut out, chars[i]);
                i += 1;
            }
        } else if c == '\'' && next == Some('\\') {
            for _ in 0..3.min(chars.len() - i) {
                blank(&mut out, chars[i]);
                i += 1;
            }
            while i < chars.len() && chars[i] != '\'' {
                blank(&mut out, chars[i]);
                i += 1;
            }
            if i < chars.len() {
                blank(&mut out, chars[i]);
                i += 1;
            }
        } else if c == '\'' && chars.get(i + 2) == Some(&'\'') {
            for _ in 0..3 {
                blank(&mut out, chars[i]);
                i += 1;
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

fn ident_before(chars: &[char], i: usize) -> bool {
    i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_')
}

/// The statement `code` begins inside, from its start to its end.
fn statement_from(code: &str) -> &str {
    let mut depth: i32 = 0;
    for (at, c) in code.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' => depth -= 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &code[..=at];
                }
            }
            ';' if depth == 0 => return &code[..at],
            _ => {}
        }
        if depth < 0 {
            return &code[..at];
        }
    }
    code
}

fn applies_rule(span: &str) -> bool {
    if span.contains("is_workspace_root") || span.contains("PROJECTS_DIR).is_dir()") {
        return true;
    }
    span.match_indices("projects_dir(").any(|(at, needle)| {
        let after = &span[at + needle.len()..];
        let mut depth = 1;
        for (offset, c) in after.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return after[offset + 1..].starts_with(".is_dir()");
                    }
                }
                _ => {}
            }
        }
        false
    })
}

/// Every non-comment line of every Rust file under `tests/`, named
/// `tests/<path>`.
fn test_tree_lines() -> Vec<SourceLine> {
    fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read tests dir").flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    collect(&root.join("tests"), &mut files);
    files.sort();
    let mut out = Vec::new();
    for file in files {
        let name = file
            .strip_prefix(root)
            .expect("walked path is under the crate")
            .to_string_lossy()
            .replace('\\', "/");
        let text = std::fs::read_to_string(&file).expect("read test source");
        out.extend(
            text.lines()
                .enumerate()
                .filter(|(_, l)| !l.trim_start().starts_with("//"))
                .map(|(n, l)| SourceLine {
                    file: name.clone(),
                    line: n + 1,
                    text: l.to_string(),
                }),
        );
    }
    out
}

fn owner_lines(lines: &[SourceLine]) -> Vec<usize> {
    body_of(lines, OWNER_FILE, OWNER_FN)
        .iter()
        .map(|l| l.line)
        .collect()
}

fn outside_owner<'a>(walks: &'a [Walk], owner: &[usize]) -> Vec<&'a Walk> {
    walks
        .iter()
        .filter(|w| w.applies_rule)
        .filter(|w| !(w.file == OWNER_FILE && owner.contains(&w.line)))
        .collect()
}

#[test]
fn the_scan_reads_walks_and_finds_the_owner_applying_the_rule() {
    let lines = production_lines();
    let found = walks(&lines);
    assert!(
        found.len() >= 10,
        "expected at least ten `ancestors()` walks under src/, got {}: the \
         scan's reading of the tree broke, and a green result below would mean \
         nothing",
        found.len()
    );
    let owner = owner_lines(&lines);
    assert!(
        !owner.is_empty(),
        "`fn {OWNER_FN}` was not found in {OWNER_FILE}; it was renamed or \
         moved, and this scan no longer knows where the one walk is"
    );
    let in_owner: Vec<&Walk> = found
        .iter()
        .filter(|w| w.file == OWNER_FILE && owner.contains(&w.line))
        .collect();
    assert!(
        in_owner.len() == 1 && in_owner[0].applies_rule,
        "{OWNER_FN} must hold one walk, and this scan must read it as applying \
         the rule; got {in_owner:?}"
    );
}

#[test]
fn no_walk_outside_the_owner_applies_the_weave_root_rule() {
    let lines = production_lines();
    let mut found = walks(&lines);
    let tests = test_tree_lines();
    assert!(
        tests.len() >= 10_000,
        "expected at least 10000 lines under tests/, got {}",
        tests.len()
    );
    found.extend(walks(&tests));
    let owner = owner_lines(&lines);
    let strays: Vec<String> = outside_owner(&found, &owner)
        .iter()
        .map(|w| format!("{}:{}", w.file, w.line))
        .collect();
    assert!(
        strays.is_empty(),
        "an upward walk applies the weave-root rule outside \
         `workspace::{OWNER_FN}`: {strays:?}. Call `{OWNER_FN}` with the \
         `WeaveSearch` the site means, and take `.next()` for the nearest"
    );
}

#[test]
fn each_spelling_of_a_stray_walk_is_reported_and_neighbours_are_not() {
    let corpus: Vec<SourceLine> = [
        (
            "a.rs",
            "    dir.ancestors().skip(1).find(|c| crate::workspace::is_workspace_root(c))",
        ),
        ("b.rs", "    let root = origin"),
        ("b.rs", "        .ancestors()"),
        ("b.rs", "        .find(|dir| is_workspace_root(dir))?;"),
        ("c.rs", "    for root in dir.ancestors().skip(1) {"),
        (
            "c.rs",
            "        let Ok(name) = dir.strip_prefix(projects_dir(root)) else {",
        ),
        ("c.rs", "            continue;"),
        ("c.rs", "        };"),
        (
            "c.rs",
            "        if !crate::workspace::is_workspace_root(root) {",
        ),
        ("c.rs", "            continue;"),
        ("c.rs", "        }"),
        ("c.rs", "    }"),
        ("d.rs", "    for root in checkout.ancestors().skip(1) {"),
        (
            "d.rs",
            "        if crate::workspace::projects_dir(root).is_dir() {",
        ),
        ("d.rs", "            return root;"),
        ("d.rs", "        }"),
        ("d.rs", "    }"),
        (
            "e.rs",
            "    let home = store.ancestors().skip(1).find_map(|root| {",
        ),
        (
            "e.rs",
            "        root.join(PROJECTS_DIR).is_dir().then_some(root)",
        ),
        ("e.rs", "    });"),
        (
            "f.rs",
            "    let root = dir.ancestors().nth(depth).unwrap_or(dir);",
        ),
        ("f.rs", "    if is_workspace_root(root) {"),
        ("f.rs", "        return root;"),
        ("f.rs", "    }"),
        (
            "g.rs",
            "    let made = dir.ancestors().map(|d| d.join(\"is_workspace_root\"));",
        ),
        (
            "h.rs",
            "    let named = dir.ancestors().find(|d| d.join(projects_dir(d)).exists());",
        ),
        (
            "i.rs",
            "    let ok = f(dir.ancestors().count()) && is_workspace_root(dir);",
        ),
        ("j.rs", "    if let Some(dir) = resolved"),
        ("j.rs", "        .ancestors()"),
        ("j.rs", "        .find(|dir| dir.join(\"projects\").is_dir())"),
        ("j.rs", "    {"),
        ("j.rs", "        panic!(\"{} holds projects/\", dir.display());"),
        ("j.rs", "    }"),
        ("k.rs", "    temp_root.ancestors().find(|dir| dir.join(crate::workspace::PROJECTS_DIR).is_dir())"),
        ("l.rs", "    let made = dir.ancestors().find(|d| d.join(\"projects/x\").is_dir());"),
    ]
    .iter()
    .enumerate()
    .map(|(n, (file, text))| SourceLine {
        file: file.to_string(),
        line: n + 1,
        text: text.to_string(),
    })
    .collect();

    let found = walks(&corpus);
    let reported: Vec<&str> = found
        .iter()
        .filter(|w| w.applies_rule)
        .map(|w| w.file.as_str())
        .collect();
    assert_eq!(
        reported,
        ["a.rs", "b.rs", "c.rs", "d.rs", "e.rs", "j.rs", "k.rs"],
        "each stray walk must be reported, and the rule applied after a walk's \
         statement ends, a needle in a string, a `projects_dir` not tested with \
         `is_dir`, a walk closed inside a call's parentheses, and a literal \
         naming a path below `projects/` must not be: \
         {found:?}"
    );
    assert_eq!(
        found.len(),
        12,
        "every `ancestors()` call in the corpus is a walk: {found:?}"
    );
}
