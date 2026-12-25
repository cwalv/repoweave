//! A test never looks for a path's own text in what rwv said.
//!
//! On Windows rwv prints a path natively in prose and with `/` in a command
//! and in JSON, and a path a test joined with `/` holds both separators. So
//! `said.contains(&path.display().to_string())` is red there over a spelling
//! alone, and `!said.contains(…)` is green without having looked.
//!
//! A finding is text made of a path by `.display()`, `.to_string_lossy()` or
//! `.to_str()` that is what `contains`, `starts_with`, `ends_with` or
//! `replace` looks for, or a side of `assert_eq!` or `assert_ne!`, there or
//! through a `let` or a `for` of the same block. A bare file name has no
//! separator and is none.
//!
//! It reads `tests/` and the unit tests of `src/`. It does not follow a path through a function, a field or a collection, and
//! does not read `==`.

use crate::common::src_scan;
use regex::Regex;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const INSTEAD: &str = r#"rwv spells one path in several ways on Windows, so look for it in any of them:
    common::says(&said, &format!("{} stays", app.display()))    words with a path in them
    common::names_path(&said, &app)                             a path alone
    .stderr(common::saying(format!("no {}", app.display())))    on an assert_cmd run
    common::path_as(&said, &root, "<root>")                     a path put out of the text
in a unit test under src/ they are crate::spelled::says and so on. Or, where one spelling is meant, name it (the last two are in repoweave::path_spelling):
    assert_eq!(line, common::native(&app))                      in prose
    assert_eq!(json["path"], wire_path(&app))                   what --json holds
    assert!(said.contains(&command_word(&app)))                 a word of a printed command"#;

static AS_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.\s*(display|to_string_lossy|to_str)\s*\(\s*\)").unwrap());

/// What stands before [`AS_TEXT`] where the text has one component.
static ONE_COMPONENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\.\s*(file_name|file_stem|extension)\(\)(\s*\.\s*\w+\(\)|\?)*\s*$").unwrap()
});

static CALLED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\w+!?)\s*(::\s*<[^()]*>)?\s*$").unwrap());

static BINDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:let\s+([^=]*?)\s*(?::[^=:]*)?=|for\s+(.*?)\s+in\b)").unwrap()
});

static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[a-z_]\w*").unwrap());

/// Calls whose result still holds the text given to them.
const KEEPS_THE_TEXT: &[&str] = &["format!", "vec!", "map", "Some", "from"];

const LOOKS_FOR_ITS_FIRST: &[&str] = &["contains", "starts_with", "ends_with", "replace"];

const NOT_CALLS: &[&str] = &["in", "return", "match", "if", "while", "mut", "move"];

struct Source<'a> {
    text: &'a str,
    /// `text` with comments and the insides of literals blanked, byte for byte.
    code: Vec<u8>,
    literals: Vec<(usize, usize)>,
}

enum Reaches {
    Comparison,
    Binding {
        names: Vec<String>,
        scope: (usize, usize),
    },
    Nothing,
}

impl<'a> Source<'a> {
    fn new(text: &'a str) -> Self {
        static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r###"(?sx) //[^\n]* | /\*.*?\*/
                | \bb?r"(.*?)" | \bb?r\#"(.*?)"\# | \bb?r\#\#"(.*?)"\#\# | \bb?r\#\#\#"(.*?)"\#\#\#
                | "((?:[^"\\]|\\.)*)" | '((?:[^'\\]|\\[^u]|\\u\{\w+\}))'"###,
            )
            .unwrap()
        });
        let mut code = text.as_bytes().to_vec();
        let mut literals = Vec::new();
        for found in TOKEN.captures_iter(text) {
            let whole = found.get(0).unwrap();
            let inside = (1..found.len()).find_map(|group| found.get(group));
            let blanked = inside.unwrap_or(whole);
            for byte in &mut code[blanked.range()] {
                if *byte != b'\n' {
                    *byte = b' ';
                }
            }
            if inside.is_some() {
                literals.push((blanked.start(), blanked.end()));
            }
        }
        Self {
            text,
            code,
            literals,
        }
    }

    fn code(&self, from: usize, to: usize) -> &str {
        std::str::from_utf8(&self.code[from..to]).expect("blanked by whole characters")
    }

    /// The first byte from `from` on that `wanted` takes outside every bracket
    /// opened after `from`, or the bracket that closes around it.
    fn ahead(&self, from: usize, wanted: impl Fn(u8) -> bool) -> usize {
        let mut depth = 0i32;
        for (at, &byte) in self.code.iter().enumerate().skip(from) {
            if depth == 0 && wanted(byte) {
                return at;
            }
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' if depth == 0 => return at,
                b')' | b']' | b'}' => depth -= 1,
                _ => {}
            }
        }
        self.code.len()
    }

    /// The name of what is called by the bracket at `open`, or nothing.
    fn called_at(&self, open: usize) -> &str {
        let before = self.code(self.floor(open.saturating_sub(80)), open);
        CALLED
            .captures(before)
            .map(|found| found.get(1).unwrap().as_str())
            .filter(|name| !NOT_CALLS.contains(name))
            .unwrap_or("")
    }

    /// Whether what `made` answers is compared as it stands. A path's
    /// `Display` compares with nothing, so this one is no path's.
    fn is_a_text_already(&self, made: &regex::Match) -> bool {
        let next = self.code(made.end(), self.code.len()).trim_start();
        let mut depth = 0;
        let open = (0..made.start()).rev().find(|&at| {
            match self.code[at] {
                b')' | b']' | b'}' => depth += 1,
                b'(' | b'[' | b'{' => depth -= 1,
                _ => {}
            }
            depth < 0
        });
        made.as_str().contains("display")
            && next.starts_with([',', ')'])
            && open.is_some_and(|open| self.called_at(open).starts_with("assert_"))
    }

    /// Where the text made at `at` goes: out through each call around it, up
    /// to the statement it stands in.
    fn reaches(&self, at: usize) -> Reaches {
        let (mut depth, mut argument) = (0, 0);
        let mut after = at;
        for here in (0..at).rev() {
            match self.code[here] {
                b')' | b']' | b'}' => depth += 1,
                b'(' | b'[' | b'{' if depth > 0 => depth -= 1,
                b'{' | b';' if depth == 0 => return self.bound(here + 1, after),
                b',' if depth == 0 => argument += 1,
                b'(' | b'[' => {
                    let called = self.called_at(here);
                    match called {
                        "assert_eq!" | "assert_ne!" if argument < 2 => return Reaches::Comparison,
                        _ if LOOKS_FOR_ITS_FIRST.contains(&called) && argument == 0 => {
                            return Reaches::Comparison
                        }
                        "" => {}
                        _ if KEEPS_THE_TEXT.contains(&called) => {}
                        _ => return Reaches::Nothing,
                    }
                    argument = 0;
                    after = self.ahead(here + 1, |_| false) + 1;
                }
                _ => {}
            }
        }
        Reaches::Nothing
    }

    fn bound(&self, statement: usize, after: usize) -> Reaches {
        let Some(found) = BINDS.captures(self.code(statement, after)) else {
            return Reaches::Nothing;
        };
        let (pattern, scope) = match (found.get(1), found.get(2)) {
            (Some(pattern), _) => {
                let from = self.ahead(after, |byte| byte == b';');
                (pattern, (from, self.ahead(from, |_| false)))
            }
            (_, Some(pattern)) => {
                let body = self.ahead(after, |byte| byte == b'{') + 1;
                (pattern, (body, self.ahead(body, |_| false)))
            }
            _ => return Reaches::Nothing,
        };
        let names = NAME
            .find_iter(pattern.as_str())
            .map(|name| name.as_str().to_owned())
            .filter(|name| !["mut", "ref", "_"].contains(&name.as_str()))
            .collect();
        Reaches::Binding { names, scope }
    }

    fn floor(&self, at: usize) -> usize {
        (0..=at)
            .rev()
            .find(|&at| self.text.is_char_boundary(at))
            .unwrap_or(0)
    }

    /// Every use of `name` in `scope`, in code or as `{name}` in a literal.
    fn uses(&self, name: &str, (from, to): (usize, usize)) -> Vec<usize> {
        let word = Regex::new(&format!(r"\b{name}\b(\s*:)?")).unwrap();
        let inline = Regex::new(&format!(r"\{{{name}[:}}]")).unwrap();
        let code = self.code(from, to);
        let in_code = word
            .find_iter(code)
            .filter(|found| {
                let before = code[..found.start()].trim_end();
                let is_a_part = before.ends_with("::") || found.as_str().ends_with(':');
                !is_a_part && (!before.ends_with('.') || before.ends_with(".."))
            })
            .map(|found| from + found.start());
        let in_literals = self
            .literals
            .iter()
            .filter(|(start, end)| from <= *start && *end <= to)
            .filter(|(start, end)| inline.is_match(&self.text[*start..*end]))
            .map(|(start, _)| *start);
        in_code.chain(in_literals).collect()
    }

    fn compared(&self, made_at: usize) -> bool {
        let mut seen = Vec::new();
        let mut to_follow = vec![made_at];
        while let Some(at) = to_follow.pop() {
            if seen.contains(&at) {
                continue;
            }
            seen.push(at);
            match self.reaches(at) {
                Reaches::Comparison => return true,
                Reaches::Binding { names, scope } => {
                    to_follow.extend(names.iter().flat_map(|name| self.uses(name, scope)));
                }
                Reaches::Nothing => {}
            }
        }
        false
    }
}

/// The lines of `text`, numbered from one, on which a path becomes text that
/// is compared.
fn compared_paths(text: &str) -> Vec<(usize, &str)> {
    let source = Source::new(text);
    let code = source.code(0, source.code.len());
    let mut lines: Vec<usize> = AS_TEXT
        .find_iter(code)
        .filter(|made| !source.is_a_text_already(made))
        .map(|made| made.start())
        .filter(|&at| !ONE_COMPONENT.is_match(&code[source.floor(at.saturating_sub(160))..at]))
        .filter(|&at| source.compared(at))
        .map(|at| text[..at].matches('\n').count())
        .collect();
    lines.dedup();
    let texts: Vec<&str> = text.lines().collect();
    lines
        .into_iter()
        .map(|line| (line + 1, texts[line].trim()))
        .collect()
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read tests dir").flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn no_test_looks_for_a_paths_own_text() {
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&package.join("tests"), &mut files);
    files.sort();
    assert!(files.len() > 100, "the walk found {} files", files.len());

    let mut sources: BTreeMap<String, String> = files
        .iter()
        .map(|file| {
            let rel = file.strip_prefix(package).unwrap().to_string_lossy();
            let text = std::fs::read_to_string(file).expect("readable source");
            (rel.replace('\\', "/"), text)
        })
        .collect();
    for line in src_scan::test_region_lines() {
        let text = sources.entry(format!("src/{}", line.file)).or_default();
        let above = line.line - 1 - text.matches('\n').count();
        text.push_str(&"\n".repeat(above));
        text.push_str(&line.text);
        text.push('\n');
    }
    assert!(sources.contains_key("src/path_spelling.rs"));

    let mut found = Vec::new();
    for (file, text) in &sources {
        for (line, text) in compared_paths(text) {
            found.push(format!("{file}:{line}: {text}"));
        }
    }
    assert!(found.is_empty(), "{INSTEAD}\n\n{}", found.join("\n"));
}

#[test]
fn a_paths_text_that_is_compared_is_found() {
    for body in [
        r#"assert!(said.contains(&app.display().to_string()), "{said}");"#,
        r#"assert!(said.contains(&format!("{} stays", app.display())));"#,
        r#"assert!(!said.contains(seat.to_str().unwrap()));"#,
        r#"assert!(csv.contains(&*seat.to_string_lossy()));"#,
        r#"run.assert().stderr(predicate::str::contains(app.display().to_string()));"#,
        r#"assert!(line.starts_with(&format!("{}: starting", lib.display())));"#,
        r#"assert_eq!(json["path"], jj.display().to_string());"#,
        r#"let said = said.replace(root.to_str().unwrap(), "<root>");"#,
        r#"let named = format!("{} stays", app.display()); assert!(said.contains(&named));"#,
        r#"let app = weave.app().display(); assert!(said.contains(&format!("git -C {app} x")));"#,
        r#"let lib = lib.display();
           for way in [format!("git -C {lib} rebase --abort"), format!("rm {lib}")] {
               assert!(said.contains(&way));
           }"#,
        r#"for want in ["user.name", &repo.display().to_string()] { said.contains(want); }"#,
    ] {
        let text = format!("fn it() {{\n{body}\n}}\n");
        assert_eq!(compared_paths(&text).len(), 1, "{body}");
    }
}

#[test]
fn what_names_its_spelling_or_is_not_compared_is_spared() {
    for body in [
        r#"assert!(common::says(&said, &format!("{} stays", app.display())));"#,
        r#"let named = format!("{} stays", app.display()); assert!(common::says(&said, &named));"#,
        r#"assert!(said.contains("stays"), "{}: {said}", app.display());"#,
        r#"assert_eq!(now, stood, "{}", dir.display());"#,
        r#"assert_eq!(line, common::native(app.join(LIB)));"#,
        r#"assert!(said.contains(&command_word(&app)));"#,
        r#"let out = git_in(app.to_str().unwrap(), &["status"]); assert!(out.contains("x"));"#,
        r#"assert!(said.contains(app.file_name().unwrap().to_str().unwrap()));"#,
        r#"let shown = "said.contains(&app.display().to_string())";"#,
        r#"// said.contains(&app.display().to_string())"#,
        r#"assert_eq!(command.display(), "git status");"#,
        r#"let path = bin.display(); assert_eq!(link, std::path::PathBuf::from("x"));"#,
        r#"{ let at = app.display(); println!("{at}"); } let at = "x"; said.contains(at);"#,
    ] {
        let text = format!("fn it() {{\n{body}\n}}\n");
        assert_eq!(compared_paths(&text), [], "{body}");
    }
}

#[test]
fn a_path_is_found_in_any_spelling_windows_reads_and_elsewhere_in_its_own() {
    use crate::common::{names_path, path_as, says};
    let app = Path::new(r"C:\w/github/app");
    for said in [r"C:\w\github\app stays", "git -C C:/w/github/app status"] {
        assert_eq!(names_path(said, app), cfg!(windows), "{said}");
    }
    assert!(names_path(r"C:\w/github/app stays", app));
    assert!(!says(r"C:\w/github/app stays", r"C:\w/github/app goes"));

    let root = Path::new(if cfg!(windows) { r"C:\w" } else { "/w" });
    let in_json = format!(r#"{{"at":{:?}}}"#, root.join("app"));
    for said in [format!("{}", root.join("app").display()), in_json] {
        let masked = path_as(&said, root, "<root>");
        assert!(
            masked.contains("<root>") && !masked.contains("w"),
            "{masked}"
        );
    }

    let holds_the_path = format!("file://{}", root.display());
    assert_eq!(
        path_as(&root.display().to_string(), root, &holds_the_path),
        holds_the_path
    );
}
