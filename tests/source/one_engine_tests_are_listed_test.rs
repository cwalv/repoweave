//! A test that a `cfg` mark on the jj engine leaves out of one engine's build
//! is named in `tests/one-engine-tests.tsv`.
//!
//! The judge that reads a suite's log can name only a test the run had. A test
//! marked `#[cfg(feature = "jj-engine")]`, or `not(...)` of it, is in one
//! engine's build and not the other's, so no log of the other engine holds its
//! name. The list says, for each such test or module of tests, which engine has
//! it and what holds the same on the other: a test that does, or in words why
//! nothing has to. Tests that show one promise stand under it, and the promise
//! says it once for all of them.
//!
//! This reads source and runs nothing of either engine. Each binary's module
//! tree is walked from `src/lib.rs` and every `tests/<area>/main.rs` through
//! its `mod` declarations, a mark on a `mod`, an inner `#![cfg]` of the file
//! it names, a mark on a `#[test]` fn, and a mark on a module declared inline
//! all read the same way: the mark's expression is evaluated for a build with
//! the feature and one without, with `unix` and `test-pause` taken as on. A
//! mark that names the feature and is spelled in a way this cannot evaluate is
//! red, never passed over.
//!
//! Marks on helpers, on statements and on items with no test beneath them are
//! not tests and need no line.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const LIST: &str = "tests/one-engine-tests.tsv";
const FEATURE: &str = "jj-engine";

type Files = BTreeMap<String, String>;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Engine {
    Jj,
    Git,
}

impl Engine {
    fn word(self) -> &'static str {
        match self {
            Engine::Jj => "jj",
            Engine::Git => "git",
        }
    }

    fn other(self) -> Engine {
        match self {
            Engine::Jj => Engine::Git,
            Engine::Git => Engine::Jj,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Presence {
    jj: bool,
    git: bool,
}

const BOTH: Presence = Presence {
    jj: true,
    git: true,
};

impl Presence {
    fn and(self, other: Presence) -> Presence {
        Presence {
            jj: self.jj && other.jj,
            git: self.git && other.git,
        }
    }

    fn on(self, engine: Engine) -> bool {
        match engine {
            Engine::Jj => self.jj,
            Engine::Git => self.git,
        }
    }
}

enum Cfg {
    Predicate(String),
    All(Vec<Cfg>),
    Any(Vec<Cfg>),
    Not(Box<Cfg>),
}

struct CfgParser<'a> {
    text: &'a [u8],
    at: usize,
}

impl CfgParser<'_> {
    fn expression(&mut self) -> Result<Cfg, String> {
        let start = self.at;
        while self
            .text
            .get(self.at)
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
        {
            self.at += 1;
        }
        let name = String::from_utf8_lossy(&self.text[start..self.at]).into_owned();
        if name.is_empty() {
            return Err(format!("an expression is expected at byte {start}"));
        }
        match self.text.get(self.at) {
            Some(b'(') => {
                self.at += 1;
                let mut parts = Vec::new();
                while self.text.get(self.at) != Some(&b')') {
                    parts.push(self.expression()?);
                    match self.text.get(self.at) {
                        Some(b',') => self.at += 1,
                        Some(b')') => {}
                        _ => return Err(format!("`,` or `)` is expected in `{name}(`")),
                    }
                }
                self.at += 1;
                match name.as_str() {
                    "all" => Ok(Cfg::All(parts)),
                    "any" => Ok(Cfg::Any(parts)),
                    "not" if parts.len() == 1 => Ok(Cfg::Not(Box::new(parts.remove(0)))),
                    other => Err(format!("`{other}(...)` is not one this reads")),
                }
            }
            Some(b'=') => {
                self.at += 1;
                if self.text.get(self.at) != Some(&b'"') {
                    return Err(format!("a string is expected after `{name} =`"));
                }
                let from = self.at + 1;
                let len = self.text[from..]
                    .iter()
                    .position(|c| *c == b'"')
                    .ok_or_else(|| format!("the string after `{name} =` is not closed"))?;
                self.at = from + len + 1;
                let value = String::from_utf8_lossy(&self.text[from..from + len]);
                Ok(Cfg::Predicate(format!("{name}={value}")))
            }
            _ => Ok(Cfg::Predicate(name)),
        }
    }
}

fn parse_cfg(expression: &str) -> Result<Cfg, String> {
    let mut parser = CfgParser {
        text: expression.as_bytes(),
        at: 0,
    };
    let parsed = parser.expression()?;
    if parser.at != expression.len() {
        return Err(format!(
            "text is left after the expression at byte {}",
            parser.at
        ));
    }
    Ok(parsed)
}

fn eval(cfg: &Cfg, jj_engine: bool) -> Result<bool, String> {
    Ok(match cfg {
        Cfg::Predicate(p) => match p.as_str() {
            "feature=jj-engine" => jj_engine,
            "feature=test-pause" | "unix" | "test" => true,
            "windows" => false,
            other => return Err(format!("`{other}` is not a predicate this reads")),
        },
        Cfg::All(parts) => {
            let mut all = true;
            for part in parts {
                all &= eval(part, jj_engine)?;
            }
            all
        }
        Cfg::Any(parts) => {
            let mut any = false;
            for part in parts {
                any |= eval(part, jj_engine)?;
            }
            any
        }
        Cfg::Not(inner) => !eval(inner, jj_engine)?,
    })
}

fn blank(out: &mut [u8], from: usize, to: usize, with: u8) {
    for byte in &mut out[from..to] {
        if *byte != b'\n' {
            *byte = with;
        }
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// `text` with every comment blanked and every string and character literal's
/// content filled with `_`, byte for byte, so that an offset in the result is
/// the same offset in `text` and a brace or bracket left is code.
fn mask(text: &str) -> String {
    let b = text.as_bytes();
    let n = b.len();
    let mut out = b.to_vec();
    let mut i = 0;
    while i < n {
        if let Some(hashes) = raw_string_at(b, i) {
            let from = i + 1 + hashes + 1;
            let mut j = from;
            while j < n
                && !(b[j] == b'"'
                    && b.len() >= j + 1 + hashes
                    && b[j + 1..j + 1 + hashes].iter().all(|c| *c == b'#'))
            {
                j += 1;
            }
            blank(&mut out, from, j.min(n), b'_');
            i = (j + 1 + hashes).min(n);
            continue;
        }
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                let end = b[i..].iter().position(|c| *c == b'\n').map_or(n, |p| i + p);
                blank(&mut out, i, end, b' ');
                i = end;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let mut depth = 0;
                let mut j = i;
                while j < n {
                    if b[j] == b'/' && b.get(j + 1) == Some(&b'*') {
                        depth += 1;
                        j += 2;
                    } else if b[j] == b'*' && b.get(j + 1) == Some(&b'/') {
                        depth -= 1;
                        j += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        j += 1;
                    }
                }
                blank(&mut out, i, j.min(n), b' ');
                i = j;
            }
            b'"' => {
                let mut j = i + 1;
                while j < n && b[j] != b'"' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                blank(&mut out, i + 1, j.min(n), b'_');
                i = j + 1;
            }
            b'\'' => {
                if b.get(i + 1) == Some(&b'\\') {
                    let mut j = i + 3;
                    while j < n && b[j] != b'\'' {
                        j += 1;
                    }
                    blank(&mut out, i + 1, j.min(n), b'_');
                    i = j + 1;
                } else {
                    let width = text[i + 1..].chars().next().map_or(0, char::len_utf8);
                    if width > 0 && b.get(i + 1 + width) == Some(&b'\'') {
                        blank(&mut out, i + 1, i + 1 + width, b'_');
                        i += width + 2;
                    } else {
                        i += 1;
                    }
                }
            }
            _ => i += 1,
        }
    }
    for byte in &mut out {
        if *byte >= 0x80 {
            *byte = b'_';
        }
    }
    String::from_utf8(out).expect("every byte left is ASCII")
}

fn raw_string_at(b: &[u8], at: usize) -> Option<usize> {
    if b[at] != b'r' {
        return None;
    }
    let glued = at > 0
        && is_ident_byte(b[at - 1])
        && !(b[at - 1] == b'b' && (at == 1 || !is_ident_byte(b[at - 2])));
    if glued {
        None
    } else {
        raw_string_hashes(b, at)
    }
}

fn raw_string_hashes(b: &[u8], at: usize) -> Option<usize> {
    let mut j = at + 1;
    while b.get(j) == Some(&b'#') {
        j += 1;
    }
    (b.get(j) == Some(&b'"')).then_some(j - at - 1)
}

fn matching(m: &[u8], open: usize, to: usize) -> Option<usize> {
    let (o, c) = match m[open] {
        b'{' => (b'{', b'}'),
        b'[' => (b'[', b']'),
        _ => return None,
    };
    let mut depth = 0;
    for (k, byte) in m.iter().enumerate().take(to).skip(open) {
        if *byte == o {
            depth += 1;
        } else if *byte == c {
            depth -= 1;
            if depth == 0 {
                return Some(k);
            }
        }
    }
    None
}

fn head_end(m: &[u8], from: usize, to: usize) -> (usize, Option<u8>) {
    let mut nest = 0i32;
    for (k, byte) in m.iter().enumerate().take(to).skip(from) {
        match byte {
            b'(' | b'[' => nest += 1,
            b')' | b']' => nest -= 1,
            b'{' | b';' if nest <= 0 => return (k, Some(*byte)),
            _ => {}
        }
    }
    (to, None)
}

fn lexical(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

struct Marked {
    file: String,
    line: usize,
    engine: Engine,
    mark: String,
    is_test: bool,
}

struct TestFn {
    binary: String,
    path: String,
    present: Presence,
}

#[derive(Default)]
struct Model {
    tests: Vec<TestFn>,
    marked: BTreeMap<(String, String), Marked>,
    problems: Vec<String>,
}

impl Model {
    /// The test `path` names in `binary`, or every test of the module it names.
    fn tests_of<'a>(&'a self, binary: &'a str, path: &'a str) -> impl Iterator<Item = &'a TestFn> {
        self.tests.iter().filter(move |t| {
            t.binary == binary
                && t.path
                    .strip_prefix(path)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
        })
    }
}

struct Mark {
    present: Presence,
    file: String,
    line: usize,
    text: String,
}

struct Walk<'a> {
    files: &'a Files,
    binary: String,
    model: &'a mut Model,
    item: regex::Regex,
    path_attr: regex::Regex,
    visited: BTreeSet<String>,
}

struct Source<'a> {
    file: &'a str,
    text: &'a str,
    masked: String,
    newlines: Vec<usize>,
}

impl Source<'_> {
    fn line(&self, offset: usize) -> usize {
        self.newlines.partition_point(|n| *n < offset) + 1
    }
}

fn squeeze(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

impl Walk<'_> {
    fn problem(&mut self, source: &Source, offset: usize, what: &str) {
        let line = source.line(offset);
        self.model
            .problems
            .push(format!("{}:{line}: {what}", source.file));
    }

    /// What a mark in `attr` (a whole attribute, squeezed) does to the engines
    /// a build holds, or none when it does not name the feature.
    fn read_mark(
        &mut self,
        source: &Source,
        offset: usize,
        attr: &str,
        inherited: Presence,
        mark: &mut Option<Mark>,
    ) -> Presence {
        if !attr.contains(FEATURE) {
            return inherited;
        }
        let inner = attr
            .strip_prefix("#[cfg(")
            .or_else(|| attr.strip_prefix("#![cfg("))
            .and_then(|rest| rest.strip_suffix(")]"));
        let Some(inner) = inner else {
            self.problem(
                source,
                offset,
                &format!(
                    "`{attr}` names the {FEATURE} feature in a way that is not a plain cfg mark; \
                     spell it `#[cfg(...)]` so that the list can read it"
                ),
            );
            return inherited;
        };
        let read = parse_cfg(inner).and_then(|c| Ok((eval(&c, true)?, eval(&c, false)?)));
        match read {
            Ok((jj, git)) => {
                let present = inherited.and(Presence { jj, git });
                mark.get_or_insert(Mark {
                    present,
                    file: source.file.to_string(),
                    line: source.line(offset),
                    text: attr.to_string(),
                });
                present
            }
            Err(why) => {
                self.problem(
                    source,
                    offset,
                    &format!("`{attr}` cannot be read ({why}); spell it with the predicates `feature = \"{FEATURE}\"`, `feature = \"test-pause\"`, `unix`, `all`, `any` and `not`"),
                );
                inherited
            }
        }
    }

    fn note(
        &mut self,
        path: &[String],
        parent: Presence,
        present: Presence,
        mark: &Option<Mark>,
        is_test: bool,
    ) {
        let Some(mark) = mark else { return };
        if present == parent || path.is_empty() {
            return;
        }
        let engine = if present.jj {
            Engine::Jj
        } else if present.git {
            Engine::Git
        } else {
            self.model.problems.push(format!(
                "{}:{}: `{}` leaves `{} {}` out of both engines' builds",
                mark.file,
                mark.line,
                mark.text,
                self.binary,
                path.join("::")
            ));
            return;
        };
        self.model.marked.insert(
            (self.binary.clone(), path.join("::")),
            Marked {
                file: mark.file.clone(),
                line: mark.line,
                engine,
                mark: mark.text.clone(),
                is_test,
            },
        );
    }

    fn file(&mut self, file: &str, path: &[String], parent: Presence, decl: Option<Mark>) {
        if !self.visited.insert(file.to_string()) {
            return;
        }
        let files = self.files;
        let Some(text) = files.get(file) else {
            self.model.problems.push(format!(
                "{file}: a `mod` declaration names this file and it is not read"
            ));
            return;
        };
        let source = Source {
            file,
            text,
            masked: mask(text),
            newlines: text.match_indices('\n').map(|(i, _)| i).collect(),
        };
        let m = source.masked.as_bytes();
        let mut present = decl.as_ref().map_or(parent, |d| d.present);
        let mut mark = decl;
        let mut at = 0;
        loop {
            while at < m.len() && m[at].is_ascii_whitespace() {
                at += 1;
            }
            if !source.masked[at..].starts_with("#![") {
                break;
            }
            let Some(close) = matching(m, at + 2, m.len()) else {
                self.problem(&source, at, "an inner attribute that is not closed");
                return;
            };
            let attr = squeeze(&source.text[at..=close]);
            present = self.read_mark(&source, at, &attr, present, &mut mark);
            at = close + 1;
        }
        self.note(path, parent, present, &mark, false);
        let mut module = path.to_vec();
        self.items(&source, at, m.len(), &mut module, &mut Vec::new(), present);
    }

    fn resolve(
        &self,
        file: &str,
        inline: &[String],
        name: &str,
        path_attr: Option<&str>,
    ) -> Vec<String> {
        let (dir, base) = file.rsplit_once('/').unwrap_or(("", file));
        let stem = base.strip_suffix(".rs").unwrap_or(base);
        if let Some(p) = path_attr {
            return vec![lexical(&format!("{dir}/{p}"))];
        }
        let mut under = if matches!(stem, "main" | "mod" | "lib") {
            dir.to_string()
        } else {
            format!("{dir}/{stem}")
        };
        for part in inline {
            under = format!("{under}/{part}");
        }
        vec![
            lexical(&format!("{under}/{name}.rs")),
            lexical(&format!("{under}/{name}/mod.rs")),
        ]
    }

    fn items(
        &mut self,
        source: &Source,
        from: usize,
        to: usize,
        module: &mut Vec<String>,
        inline: &mut Vec<String>,
        parent: Presence,
    ) {
        let m = source.masked.as_bytes();
        let mut attrs: Vec<(usize, usize)> = Vec::new();
        let mut at = from;
        while at < to {
            if m[at].is_ascii_whitespace() {
                at += 1;
                continue;
            }
            if m[at] == b'#' {
                let inner = m.get(at + 1) == Some(&b'!');
                let open = at + 1 + usize::from(inner);
                if m.get(open) == Some(&b'[') {
                    let Some(close) = matching(m, open, to) else {
                        self.problem(source, at, "an attribute that is not closed");
                        return;
                    };
                    if inner {
                        let attr = squeeze(&source.text[at..=close]);
                        if attr.contains(FEATURE) {
                            self.problem(
                                source,
                                at,
                                &format!("`{attr}` is an inner attribute below the top of a file; this reads it only there"),
                            );
                        }
                    } else {
                        attrs.push((at, close));
                    }
                    at = close + 1;
                    continue;
                }
            }
            let (end, term) = head_end(m, at, to);
            let head = &source.masked[at..end];
            let kind = self
                .item
                .captures(head)
                .map(|c| (c[1].to_string(), c[2].to_string()));
            let after_block = |term: Option<u8>| -> Option<usize> {
                match term {
                    Some(b'{') => matching(m, end, to).map(|c| c + 1),
                    Some(_) => Some(end + 1),
                    None => Some(to),
                }
            };
            let Some((keyword, name)) = kind else {
                let call = head.trim_start();
                if !call.starts_with("macro_rules")
                    && call.split_once('!').is_some_and(|(callee, _)| {
                        !callee.is_empty()
                            && callee
                                .chars()
                                .all(|c| c.is_alphanumeric() || c == '_' || c == ':')
                    })
                {
                    for (start, close) in &attrs {
                        let attr = squeeze(&source.text[*start..=*close]);
                        if attr.contains(FEATURE) {
                            self.problem(
                                source,
                                *start,
                                &format!(
                                    "`{attr}` marks a macro call, which may define tests this cannot see; \
                                     write the tests out under the mark, or mark a module that holds the call"
                                ),
                            );
                        }
                    }
                }
                attrs.clear();
                let Some(next) = after_block(term) else {
                    self.problem(source, at, "a block that is not closed");
                    return;
                };
                at = next;
                continue;
            };
            let squeezed: Vec<(usize, String)> = attrs
                .iter()
                .map(|(s, e)| (*s, squeeze(&source.text[*s..=*e])))
                .collect();
            attrs.clear();
            let is_test = keyword == "fn" && squeezed.iter().any(|(_, a)| a == "#[test]");
            let mut present = parent;
            let mut mark = None;
            if is_test || keyword == "mod" {
                for (offset, attr) in &squeezed {
                    present = self.read_mark(source, *offset, attr, present, &mut mark);
                }
            }
            let mut path = module.clone();
            path.push(name.clone());
            let Some(next) = after_block(term) else {
                self.problem(source, at, "a block that is not closed");
                return;
            };
            if is_test {
                self.model.tests.push(TestFn {
                    binary: self.binary.clone(),
                    path: path.join("::"),
                    present,
                });
                self.note(&path, parent, present, &mark, true);
            } else if keyword == "mod" && term == Some(b'{') {
                self.note(&path, parent, present, &mark, false);
                module.push(name.clone());
                inline.push(name);
                let close = next - 1;
                self.items(source, end + 1, close, module, inline, present);
                inline.pop();
                module.pop();
            } else if keyword == "mod" && term == Some(b';') {
                let path_attr = squeezed
                    .iter()
                    .find_map(|(_, a)| self.path_attr.captures(a).map(|c| c[1].to_string()));
                let candidates = self.resolve(source.file, inline, &name, path_attr.as_deref());
                match candidates.iter().find(|c| self.files.contains_key(*c)) {
                    Some(found) => {
                        let found = found.clone();
                        self.file(&found, &path, parent, mark.map(|mk| Mark { present, ..mk }));
                    }
                    None => self.problem(
                        source,
                        at,
                        &format!(
                            "`mod {name};` names no file (looked for {})",
                            candidates.join(", ")
                        ),
                    ),
                }
            }
            at = next;
        }
    }
}

fn model(files: &Files) -> Model {
    let mut model = Model::default();
    let mut roots = vec![("lib".to_string(), "src/lib.rs".to_string())];
    for file in files.keys() {
        let parts: Vec<&str> = file.split('/').collect();
        if parts.len() == 3 && parts[0] == "tests" && parts[2] == "main.rs" {
            roots.push((parts[1].to_string(), file.clone()));
        }
    }
    let item = regex::Regex::new(
        r#"^(?:pub(?:\s*\([^)]*\))?\s+)?(?:(?:async|unsafe|const|extern(?:\s+"[^"]*")?)\s+)*(fn|mod)\s+(\w+)"#,
    )
    .expect("the item pattern compiles");
    let path_attr =
        regex::Regex::new(r#"^#\[path="([^"]+)"\]$"#).expect("the path pattern compiles");
    for (binary, root) in roots {
        if !files.contains_key(&root) {
            continue;
        }
        let mut walk = Walk {
            files,
            binary,
            model: &mut model,
            item: item.clone(),
            path_attr: path_attr.clone(),
            visited: BTreeSet::new(),
        };
        walk.file(&root, &[], BOTH, None);
    }
    model
}

struct Line {
    number: usize,
    binary: String,
    path: String,
    engine: Option<Engine>,
}

struct Answer {
    number: usize,
    engine: Option<Engine>,
    counterpart: String,
}

#[derive(Default)]
struct List {
    lines: Vec<Line>,
    answers: Vec<Answer>,
}

const PROMISE: &str = "promise: ";

fn parse_list(list: &str, out: &mut Vec<String>) -> List {
    let mut read = List::default();
    let mut promises: BTreeMap<&str, usize> = BTreeMap::new();
    let mut open: Option<(usize, Option<Engine>)> = None;
    let mut bare: BTreeSet<usize> = BTreeSet::new();
    for (index, raw) in list.lines().enumerate() {
        let number = index + 1;
        if raw.trim().is_empty() || raw.starts_with('#') {
            continue;
        }
        let mut line = |what: &str, engine: Option<Engine>, out: &mut Vec<String>| {
            match what
            .split_once(' ')
        {
            Some((binary, path)) if !path.contains([' ', '\t']) => read.lines.push(Line {
                number,
                binary: binary.to_string(),
                path: path.to_string(),
                engine,
            }),
            _ => out.push(format!(
                "{LIST}:{number}: a test is `<binary> <test or module>`, with one space between and nothing after"
            )),
        }
        };
        if let Some(test) = raw.strip_prefix("  ") {
            match open {
                Some((promise, engine)) => {
                    bare.remove(&promise);
                    line(test, engine, out);
                }
                None => out.push(format!(
                    "{LIST}:{number}: a line that begins with two spaces names a test of the promise above it, and there is none"
                )),
            }
            continue;
        }
        open = None;
        let columns: Vec<&str> = raw.split('\t').collect();
        let [what, engine, counterpart] = columns[..] else {
            out.push(format!(
                "{LIST}:{number}: a line is `<binary> <test or module>` or `{PROMISE}<words>`, the engine that has it, and what holds the same on the other, with tabs between; this has {} columns",
                columns.len()
            ));
            continue;
        };
        let engine = match engine {
            "jj" => Some(Engine::Jj),
            "git" => Some(Engine::Git),
            other => {
                out.push(format!(
                    "{LIST}:{number}: the engine is `jj` or `git`, the one that HAS the test; this says `{other}`"
                ));
                None
            }
        };
        if let Some(promise) = what.strip_prefix(PROMISE) {
            if let Some(first) = promises.insert(promise, number) {
                out.push(format!(
                    "{LIST}:{number}: this promise is already said at line {first}; put its tests there"
                ));
            }
            open = Some((number, engine));
            bare.insert(number);
        } else {
            line(what, engine, out);
        }
        read.answers.push(Answer {
            number,
            engine,
            counterpart: counterpart.to_string(),
        });
    }
    for number in bare {
        out.push(format!(
            "{LIST}:{number}: no test stands under this promise; name them below it, each after two spaces"
        ));
    }
    read
}

fn answered(model: &Model, answer: &Answer) -> Result<(), String> {
    let said = &answer.counterpart;
    if ["none: ", "gap: ", "cost: "].iter().any(|kind| {
        said.strip_prefix(kind)
            .is_some_and(|w| !w.trim().is_empty())
    }) {
        return Ok(());
    }
    let Some(named) = said.strip_prefix("holds: ") else {
        return Err(
            "the last column is `holds: <binary> <test>`, `none: <why>`, `gap: <what should hold it>` or \
             `cost: <what is counted>`"
                .to_string(),
        );
    };
    let mut words = named.split_whitespace();
    let (Some(binary), Some(path)) = (words.next(), words.next()) else {
        return Err("`holds:` is followed by `<binary> <test>`".to_string());
    };
    let named_tests: Vec<&TestFn> = model.tests_of(binary, path).collect();
    if named_tests.is_empty() {
        return Err(format!(
            "`holds: {named}` names no test or module of tests in binary `{binary}`"
        ));
    }
    match answer.engine.map(Engine::other) {
        Some(stands_in) if !named_tests.iter().any(|t| t.present.on(stands_in)) => Err(format!(
            "`holds: {named}` is itself left out of the {} engine's build, the engine it is to stand in for",
            stands_in.word()
        )),
        _ => Ok(()),
    }
}

fn findings(files: &Files, list: &str) -> Vec<String> {
    let model = model(files);
    let mut out = model.problems.clone();
    let List { lines, answers } = parse_list(list, &mut out);

    let mut listed: BTreeMap<(&str, &str), &Line> = BTreeMap::new();
    for line in &lines {
        if let Some(first) = listed.insert((&line.binary, &line.path), line) {
            out.push(format!(
                "{LIST}:{}: `{} {}` is already listed at line {}",
                line.number, line.binary, line.path, first.number
            ));
        }
    }

    let mut named_in_its_module: BTreeSet<(&str, &str)> = BTreeSet::new();
    for ((binary, path), marked) in &model.marked {
        let engine = marked.engine;
        let other = engine.other();
        let tests: Vec<&TestFn> = model
            .tests_of(binary, path)
            .filter(|t| t.present.on(engine))
            .collect();
        if tests.is_empty() {
            continue;
        }
        let as_a_whole = listed.contains_key(&(binary.as_str(), path.as_str()));
        let (named, unnamed): (Vec<&TestFn>, Vec<&TestFn>) = tests
            .into_iter()
            .partition(|t| listed.contains_key(&(t.binary.as_str(), t.path.as_str())));
        if !marked.is_test {
            for test in &named {
                if as_a_whole {
                    out.push(format!(
                        "{LIST}:{}: `{binary} {}` is in `{binary} {path}`, which is listed as a whole; name the one or the other",
                        listed[&(test.binary.as_str(), test.path.as_str())].number,
                        test.path
                    ));
                }
                named_in_its_module.insert((&test.binary, &test.path));
            }
        }
        let missing: Vec<&str> = if as_a_whole {
            Vec::new()
        } else if named.is_empty() {
            vec![path]
        } else {
            unnamed.iter().map(|t| t.path.as_str()).collect()
        };
        for path in missing {
            out.push(format!(
                "{}:{}: `{}` leaves `{binary} {path}` out of the {} engine's build, and {LIST} has no line for it; \
                 add `  {binary} {path}` under the promise it shows, \
                 or `{binary} {path}<TAB>{}<TAB>holds: <binary> <test that holds the same on {}>`",
                marked.file,
                marked.line,
                marked.mark,
                other.word(),
                engine.word(),
                other.word(),
            ));
        }
    }

    for line in &lines {
        let key = (line.binary.clone(), line.path.clone());
        let has = match model.marked.get(&key) {
            Some(marked) if model.tests_of(&line.binary, &line.path).next().is_none() => {
                out.push(format!(
                    "{LIST}:{}: `{} {}` is marked at {}:{} and holds no test; delete the line",
                    line.number, line.binary, line.path, marked.file, marked.line
                ));
                continue;
            }
            Some(marked) => marked.engine,
            None if named_in_its_module.contains(&(line.binary.as_str(), line.path.as_str())) => {
                let test = model
                    .tests_of(&line.binary, &line.path)
                    .next()
                    .expect("the module holds it");
                if test.present.jj {
                    Engine::Jj
                } else {
                    Engine::Git
                }
            }
            None => {
                out.push(format!(
                    "{LIST}:{}: no cfg mark leaves `{} {}` out of an engine's build; delete the line, or mend the name",
                    line.number, line.binary, line.path
                ));
                continue;
            }
        };
        if line.engine.is_some_and(|said| said != has) {
            out.push(format!(
                "{LIST}:{}: `{} {}` is left out of the {} engine's build, so the {} engine HAS it; this line says {}",
                line.number,
                line.binary,
                line.path,
                has.other().word(),
                has.word(),
                has.other().word()
            ));
        }
    }

    for answer in &answers {
        if let Err(why) = answered(&model, answer) {
            out.push(format!("{LIST}:{}: {why}", answer.number));
        }
    }
    out
}

fn read_tree(root: &Path) -> Files {
    fn walk(root: &Path, dir: &Path, files: &mut Files) {
        for entry in std::fs::read_dir(dir)
            .expect("a source directory is readable")
            .flatten()
        {
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if path.is_dir() {
                if rel != "tests/fixtures" {
                    walk(root, &path, files);
                }
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("{rel} is readable: {e}"));
                files.insert(rel, text);
            }
        }
    }
    let mut files = Files::new();
    walk(root, &root.join("src"), &mut files);
    walk(root, &root.join("tests"), &mut files);
    files
}

fn member_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn every_test_one_engine_leaves_out_is_listed_with_what_holds_it_on_the_other() {
    let root = member_root();
    let files = read_tree(&root);
    let list = std::fs::read_to_string(root.join(LIST))
        .unwrap_or_else(|e| panic!("{LIST} is readable: {e}"));
    let found = findings(&files, &list);
    assert!(
        found.is_empty(),
        "tests one engine's build leaves out and {LIST} disagree:\n  {}",
        found.join("\n  ")
    );
}

#[test]
fn the_walk_reaches_the_tests_and_the_marks_there_are() {
    let model = model(&read_tree(&member_root()));
    assert!(
        model.tests.len() > 5000,
        "the walk found {} tests",
        model.tests.len()
    );
    assert!(
        model.marked.len() >= 10,
        "the walk found {} marked items",
        model.marked.len()
    );
    assert!(
        model.problems.is_empty(),
        "the walk could not read:\n  {}",
        model.problems.join("\n  ")
    );
}

fn tree(files: &[(&str, &str)]) -> Files {
    files
        .iter()
        .map(|(path, text)| (path.to_string(), text.to_string()))
        .collect()
}

const LIB: (&str, &str) = ("src/lib.rs", "");

fn one_file_binary(body: &str) -> Files {
    tree(&[
        LIB,
        (
            "tests/area/main.rs",
            "mod left_out_test;\n#[cfg(feature = \"jj-engine\")]\nmod jj_only_test;\n",
        ),
        ("tests/area/left_out_test.rs", body),
        ("tests/area/jj_only_test.rs", "#[test]\nfn a_jj_test() {}\n"),
    ])
}

const JJ_ONLY_LINE: &str = "area jj_only_test\tjj\tnone: the git engine has no such thing\n";

#[test]
fn each_spelling_of_the_mark_is_read() {
    let files = tree(&[
        (
            "src/lib.rs",
            "#[cfg(feature = \"jj-engine\")]\npub(crate) mod jj;\nmod inline {\n    #[cfg(test)]\n    mod tests {\n        #[test]\n        fn in_lib() {}\n    }\n}\n",
        ),
        (
            "src/jj/mod.rs",
            "#[cfg(test)]\nmod tests {\n    #[test]\n    fn in_jj() {}\n}\n",
        ),
        (
            "tests/area/main.rs",
            "#[path = \"../common/mod.rs\"]\nmod common;\n\
             #[cfg(feature = \"jj-engine\")]\nmod by_feature_test;\n\
             #[cfg(not(feature = \"jj-engine\"))]\nmod by_not_test;\n\
             #[cfg(all(feature = \"jj-engine\", feature = \"test-pause\"))]\nmod by_all_pause_test;\n\
             #[cfg(all(feature = \"jj-engine\", unix))]\nmod by_all_unix_test;\nmod whole_file_test;\nmod on_fns_test;\nmod inline_test;\n",
        ),
        ("tests/common/mod.rs", "#[cfg(feature = \"jj-engine\")]\npub fn helper() {}\n"),
        ("tests/area/by_feature_test.rs", "#[test]\nfn t() {}\n"),
        ("tests/area/by_not_test.rs", "#[test]\nfn t() {}\n"),
        ("tests/area/by_all_pause_test.rs", "#[test]\nfn t() {}\n"),
        ("tests/area/by_all_unix_test.rs", "#[test]\nfn t() {}\n"),
        (
            "tests/area/whole_file_test.rs",
            "//! doc\n#![cfg(not(feature = \"jj-engine\"))]\n#[test]\nfn t() {}\n",
        ),
        (
            "tests/area/on_fns_test.rs",
            "#[cfg(all(unix, not(feature = \"jj-engine\")))]\n#[test]\nfn by_all_unix_not() {}\n\
             #[test]\n#[cfg(feature = \"jj-engine\")]\nfn test_first() {}\n\
             #[cfg(feature = \"jj-engine\")]\nfn a_helper() {}\n\
             fn plain() { #[cfg(feature = \"jj-engine\")] let _x = 1; }\n",
        ),
        (
            "tests/area/inline_test.rs",
            "#[cfg(feature = \"jj-engine\")]\nmod in_both {\n    #[test]\n    fn t() { let _ = \"}\"; let _c = '{'; }\n    #[test]\n    #[cfg(feature = \"jj-engine\")]\n    fn already_left_out() {}\n}\n\
             #[cfg(feature = \"jj-engine\")]\nmod no_tests {\n    pub fn helper() {}\n}\n",
        ),
    ]);
    let model = model(&files);
    assert!(model.problems.is_empty(), "{:?}", model.problems);
    let marked: Vec<(String, String, Engine)> = model
        .marked
        .iter()
        .map(|((b, p), m)| (b.clone(), p.clone(), m.engine))
        .collect();
    let names: Vec<String> = marked.iter().map(|(b, p, _)| format!("{b} {p}")).collect();
    for expected in [
        "lib jj",
        "area by_feature_test",
        "area by_not_test",
        "area by_all_pause_test",
        "area by_all_unix_test",
        "area whole_file_test",
        "area on_fns_test::by_all_unix_not",
        "area on_fns_test::test_first",
        "area inline_test::in_both",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "{expected} not in {names:?}"
        );
    }
    assert!(
        !names
            .iter()
            .any(|n| n.contains("a_helper") || n.contains("already_left_out")),
        "{names:?}"
    );
    let by = |name: &str| {
        marked
            .iter()
            .find(|(b, p, _)| format!("{b} {p}") == name)
            .map(|(_, _, e)| *e)
    };
    assert_eq!(by("area by_not_test"), Some(Engine::Git));
    assert_eq!(by("area whole_file_test"), Some(Engine::Git));
    assert_eq!(by("area on_fns_test::by_all_unix_not"), Some(Engine::Git));
    assert_eq!(by("area by_all_pause_test"), Some(Engine::Jj));
}

#[test]
fn a_mark_with_no_line_is_red_and_says_the_line_to_add() {
    let files = one_file_binary("#[test]\nfn plain() {}\n");
    let found = findings(&files, "");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("tests/area/main.rs:2: ")
            && found[0].contains("or `area jj_only_test<TAB>jj<TAB>holds: "),
        "{}",
        found[0]
    );
    assert!(findings(&files, JJ_ONLY_LINE).is_empty());
}

#[test]
fn a_mark_on_a_test_fn_with_no_line_is_red() {
    let files =
        one_file_binary("#[cfg(not(feature = \"jj-engine\"))]\n#[test]\nfn only_git() {}\n");
    let found = findings(&files, JJ_ONLY_LINE);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("tests/area/left_out_test.rs:1: ")
            && found[0].contains("`area left_out_test::only_git`"),
        "{}",
        found[0]
    );
}

#[test]
fn a_line_with_no_mark_is_red() {
    let files = one_file_binary("#[test]\nfn plain() {}\n");
    let list = format!("{JJ_ONLY_LINE}area left_out_test::plain\tgit\tnone: nothing\n");
    let found = findings(&files, &list);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with(
            "tests/one-engine-tests.tsv:2: no cfg mark leaves `area left_out_test::plain`"
        ),
        "{}",
        found[0]
    );
}

#[test]
fn a_counterpart_that_does_not_exist_or_is_left_out_on_its_own_engine_is_red() {
    let files = one_file_binary(
        "#[test]\nfn on_both() {}\n#[cfg(feature = \"jj-engine\")]\n#[test]\nfn on_jj() {}\n",
    );
    let line = |counterpart: &str| {
        format!("area left_out_test::on_jj\tjj\tnone: x\narea jj_only_test\tjj\t{counterpart}\n")
    };
    assert!(findings(&files, &line("holds: area left_out_test::on_both")).is_empty());

    let missing = findings(&files, &line("holds: area left_out_test::nowhere"));
    assert_eq!(missing.len(), 1, "{missing:?}");
    assert!(missing[0].contains("names no test"), "{}", missing[0]);

    let wrong_engine = findings(&files, &line("holds: area left_out_test::on_jj"));
    assert_eq!(wrong_engine.len(), 1, "{wrong_engine:?}");
    assert!(
        wrong_engine[0].contains("itself left out of the git engine's build"),
        "{}",
        wrong_engine[0]
    );
}

#[test]
fn a_spelling_that_cannot_be_read_is_red() {
    for body in [
        "#[cfg(all(target_os = \"linux\", feature = \"jj-engine\"))]\n#[test]\nfn t() {}\n",
        "#[cfg_attr(feature = \"jj-engine\", ignore)]\n#[test]\nfn t() {}\n",
        "#[cfg(feature = \"jj-engine\"]\n#[test]\nfn t() {}\n",
    ] {
        let files = one_file_binary(body);
        let found = findings(&files, JJ_ONLY_LINE);
        assert!(
            found
                .iter()
                .any(|f| f.starts_with("tests/area/left_out_test.rs:1: ")),
            "{body}: {found:?}"
        );
    }
}

#[test]
fn a_column_this_cannot_read_is_red() {
    let files = one_file_binary("#[test]\nfn plain() {}\n");
    for line in [
        "area jj_only_test\tjj\n",
        "area jj_only_test\tgit\tnone: x\n",
        "area jj_only_test\tjj\tbecause\n",
        "area jj_only_test\tjj\tnone: \n",
        "area jj_only_test\tjj\tcost: \n",
    ] {
        assert!(!findings(&files, line).is_empty(), "{line}");
    }
}

#[test]
fn a_mark_on_a_macro_call_is_red_and_one_on_a_helper_is_not() {
    let called = one_file_binary("#[cfg(feature = \"jj-engine\")]\nsome_tests! { a b }\n");
    let found = findings(&called, JJ_ONLY_LINE);
    assert!(
        found
            .iter()
            .any(|f| f.starts_with("tests/area/left_out_test.rs:1: ")
                && f.contains("marks a macro call")),
        "{found:?}"
    );
    let helpers = one_file_binary(
        "#[cfg(feature = \"jj-engine\")]\nuse std::fmt;\n#[cfg(feature = \"jj-engine\")]\nconst X: u8 = 1;\n#[cfg(feature = \"jj-engine\")]\nmacro_rules! m { () => {} }\n",
    );
    assert!(findings(&helpers, JJ_ONLY_LINE).is_empty());
}

#[test]
fn a_promise_names_the_tests_that_show_it_and_answers_once_for_them() {
    let mark = "#[cfg(not(feature = \"jj-engine\"))]\n#[test]\n";
    let files = one_file_binary(&format!(
        "{mark}fn one() {{}}\n{mark}fn two() {{}}\n#[test]\nfn on_both() {{}}\n"
    ));
    let of = |list: &str| findings(&files, &format!("{JJ_ONLY_LINE}{list}"));
    let promise = "promise: nothing is lost\tgit\t";
    let (one, two) = ("  area left_out_test::one\n", "  area left_out_test::two\n");
    for answer in [
        "holds: area jj_only_test::a_jj_test (in part)",
        "gap: no test looks",
        "cost: git's",
    ] {
        let found = of(&format!("{promise}{answer}\n{one}{two}"));
        assert!(found.is_empty(), "{answer}: {found:?}");
    }
    for (list, said) in [
        (
            format!("{promise}gap: x\n{one}"),
            "`  area left_out_test::two` under the promise",
        ),
        (
            format!("{promise}gap: x\n{one}{two}{two}"),
            "is already listed at line 4",
        ),
        (
            format!("{promise}gap: x\n{one}{two}  area left_out_test::on_both\n"),
            "no cfg mark leaves",
        ),
        (
            format!("{promise}because\n{one}{two}"),
            "the last column is",
        ),
        (
            format!("{promise}holds: area left_out_test::one\n{one}{two}"),
            "itself left out of the jj engine's build",
        ),
        (
            format!("{promise}gap: x\n{one}{promise}gap: x\n{two}"),
            "already said at line 2",
        ),
        (
            format!("{promise}gap: x\n{one}{two}promise: more\tgit\tgap: x\n"),
            "no test stands under this promise",
        ),
        (
            format!("{promise}gap: x\n{one}{two}  area\n"),
            "with one space between and nothing after",
        ),
    ] {
        let found = of(&list);
        assert!(
            found.len() == 1 && found[0].contains(said),
            "{list}: {found:?}"
        );
    }
    let found = of(&format!("{one}{promise}gap: x\n{one}{two}"));
    assert!(
        found.len() == 1 && found[0].contains("there is none"),
        "{found:?}"
    );
    let found = of(&format!("promise: nothing is lost\tjj\tgap: x\n{one}{two}"));
    assert!(
        found.len() == 2 && found[0].contains("so the git engine HAS it"),
        "{found:?}"
    );
}

#[test]
fn a_marked_module_is_listed_as_a_whole_or_by_each_of_its_tests() {
    let files = tree(&[
        LIB,
        (
            "tests/area/main.rs",
            "#[cfg(not(feature = \"jj-engine\"))]\nmod git_only_test;\n",
        ),
        (
            "tests/area/git_only_test.rs",
            "#[test]\nfn one() {}\n#[test]\nfn two() {}\n",
        ),
    ]);
    let whole = "area git_only_test\tgit\tgap: x\n";
    let one = "area git_only_test::one\tgit\tgap: x\n";
    let two = "promise: y\tgit\tgap: x\n  area git_only_test::two\n";
    assert!(findings(&files, whole).is_empty());
    assert!(findings(&files, &format!("{one}{two}")).is_empty());
    let found = findings(&files, one);
    assert!(
        found.len() == 1 && found[0].contains("leaves `area git_only_test::two` out"),
        "{found:?}"
    );
    let found = findings(&files, &format!("{whole}{one}"));
    assert!(
        found.len() == 1 && found[0].contains("listed as a whole"),
        "{found:?}"
    );
}
