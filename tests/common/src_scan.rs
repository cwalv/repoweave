//! Reads `src/` so a pin's input is the source tree itself.
//!
//! A pin whose input is a list its author typed is a copy of the thing it
//! claims to pin, and drifts with it silently. These helpers hand a test the
//! production lines of `src/` — comment lines dropped, `#[cfg(test)]`-gated
//! items skipped by brace depth so a fixture quoting a forbidden shape is not
//! read as a live use. A gated `mod <name>;` takes its file along, and what that
//! declares, unless an ungated declaration reaches the file too; the module tree
//! decides it, never a file's name.
//!
//! Residue, for anyone extending this: the comment filter is line-leading
//! `//` only. A `/* … */` block and a trailing `// …` after code are both
//! scanned as production text, so a needle sitting in one is a false positive
//! a caller has to notice.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// The crate's `src/` directory.
pub fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// One production line: path relative to `src/`, 1-based line number, text.
#[derive(Debug, Clone)]
pub struct SourceLine {
    pub file: String,
    pub line: usize,
    pub text: String,
}

impl SourceLine {
    /// `file:line`, the clickable form to name a site in a failure message.
    pub fn site(&self) -> String {
        format!("{}:{}", self.file, self.line)
    }
}

/// A `mod <name>;` line, with what the attributes above it say.
pub struct Declaration {
    pub name: String,
    pub path: Option<String>,
    /// Each `cfg` attribute, as written.
    pub cfgs: Vec<String>,
}

impl Declaration {
    fn is_for_tests(&self) -> bool {
        self.cfgs.iter().any(|cfg| gates_a_test(cfg))
    }
}

fn gates_a_test(line: &str) -> bool {
    line.starts_with("#[cfg(test)]") || line.starts_with("#[cfg(all(test,")
}

/// Every module `text` declares in a file of its own.
pub fn declarations(text: &str) -> Vec<Declaration> {
    let decl = regex::Regex::new(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;").unwrap();
    let path_attr = regex::Regex::new(r#"^\s*#\[path\s*=\s*"([^"]+)"\]"#).unwrap();
    let mut out = Vec::new();
    let (mut path, mut cfgs) = (None, Vec::new());
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(c) = path_attr.captures(line) {
            path = Some(c[1].to_string());
        } else if trimmed.starts_with("#[cfg(") {
            cfgs.push(trimmed.to_string());
        } else if let Some(c) = decl.captures(line) {
            out.push(Declaration {
                name: c[1].to_string(),
                path: path.take(),
                cfgs: std::mem::take(&mut cfgs),
            });
        } else if !trimmed.starts_with("#[") {
            (path, cfgs) = (None, Vec::new());
        }
    }
    out
}

/// Where rustc looks for a module declared in `file`: beside a `main.rs`,
/// `lib.rs` or `mod.rs`, in a directory named after any other file, and
/// relative to the declaring file's own directory for a `#[path]`.
pub fn files_of(file: &Path, declared: &Declaration) -> Vec<PathBuf> {
    let dir = file.parent().expect("a source file has a directory");
    if let Some(path) = &declared.path {
        return vec![dir.join(path)];
    }
    let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let base = match stem {
        "main" | "lib" | "mod" => dir.to_path_buf(),
        _ => dir.join(stem),
    };
    let name = &declared.name;
    vec![
        base.join(format!("{name}.rs")),
        base.join(name).join("mod.rs"),
    ]
}

/// `path` with its `.` and `..` components folded away, by spelling alone.
pub fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Of `files`, those a `#[cfg(test)]` declaration reaches and no declaration
/// without one does. A file nothing declares is a root, never one of these.
fn for_tests_only(files: &[PathBuf]) -> BTreeSet<PathBuf> {
    let mut declared = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(file).expect("read source file");
        for one in declarations(&text) {
            let candidates = files_of(file, &one).into_iter().map(|at| lexical(&at));
            let found = candidates.filter(|at| files.contains(at));
            declared.extend(found.map(|at| (file, at, one.is_for_tests())));
        }
    }
    let reached = |mut open: Vec<PathBuf>, through_test_gates: bool| {
        let mut found = BTreeSet::new();
        while let Some(file) = open.pop() {
            if found.insert(file.clone()) {
                let from = declared.iter().filter(|(by, ..)| **by == file);
                let from = from.filter(|(.., for_tests)| through_test_gates || !for_tests);
                open.extend(from.map(|(_, at, _)| at.clone()));
            }
        }
        found
    };
    let is_root = |file: &&PathBuf| !declared.iter().any(|(_, at, _)| at == *file);
    let in_production = reached(files.iter().filter(is_root).cloned().collect(), false);
    let gated = declared.iter().filter(|(.., for_tests)| *for_tests);
    let in_tests = reached(gated.map(|(_, at, _)| at.clone()).collect(), true);
    &in_tests - &in_production
}

/// Every production line under `src/`, in a stable file order.
pub fn production_lines() -> Vec<SourceLine> {
    production_lines_in(&src_dir())
}

/// [`production_lines`], of another directory of sources.
pub fn production_lines_in(src: &Path) -> Vec<SourceLine> {
    let mut files = Vec::new();
    collect_rust_files(src, &mut files);
    files.sort();
    let for_tests = for_tests_only(&files);
    files.retain(|file| !for_tests.contains(file));

    let mut out = Vec::new();
    for file in &files {
        let rel = file
            .strip_prefix(src)
            .expect("walked path is under src/")
            .to_string_lossy()
            .replace('\\', "/");
        let text = std::fs::read_to_string(file).expect("read source file");
        scan(&rel, &text, &mut out);
    }
    out
}

/// The name of every pause point `src/` declares.
pub fn pause_points() -> std::collections::BTreeSet<String> {
    let declared = |line: SourceLine| {
        let (_, named) = line.text.split_once("test_pause::point(\"")?;
        named.split('"').next().map(str::to_owned)
    };
    production_lines()
        .into_iter()
        .chain(test_region_lines())
        .filter_map(declared)
        .collect()
}

/// Every line under `src/` inside a `#[cfg(test)]`-gated item: the lines
/// [`production_lines`] leaves out, comments included.
pub fn test_region_lines() -> Vec<SourceLine> {
    test_region_lines_in(&src_dir())
}

/// [`test_region_lines`], of another directory of sources.
pub fn test_region_lines_in(src: &Path) -> Vec<SourceLine> {
    let mut files = Vec::new();
    collect_rust_files(src, &mut files);
    files.sort();
    let for_tests = for_tests_only(&files);

    let mut out = Vec::new();
    for file in &files {
        let rel = file
            .strip_prefix(src)
            .expect("walked path is under src/")
            .to_string_lossy()
            .replace('\\', "/");
        let text = std::fs::read_to_string(file).expect("read source file");
        if for_tests.contains(file) {
            out.extend(text.lines().enumerate().map(|(n, text)| SourceLine {
                file: rel.clone(),
                line: n + 1,
                text: text.to_string(),
            }));
            continue;
        }
        let lines: Vec<&str> = text.lines().collect();
        let mut i = 0;
        while i < lines.len() {
            let trimmed = lines[i].trim_start();
            if gates_a_test(trimmed) {
                let end = end_of_gated_item(&lines, i + 1);
                out.extend((i..end).map(|n| SourceLine {
                    file: rel.clone(),
                    line: n + 1,
                    text: lines[n].to_string(),
                }));
                i = end;
                continue;
            }
            i += 1;
        }
    }
    out
}

fn collect_rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read src dir").flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn scan(rel: &str, text: &str, out: &mut Vec<SourceLine>) {
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim_start();
        if gates_a_test(trimmed) {
            i = end_of_gated_item(&lines, i + 1);
            continue;
        }
        if !trimmed.starts_with("//") {
            out.push(SourceLine {
                file: rel.to_string(),
                line: i + 1,
                text: lines[i].to_string(),
            });
        }
        i += 1;
    }
}

/// Index one past the `#[cfg(test)]`-gated item beginning at `start`: a brace
/// block tracked by depth, so a nested `mod`/`fn`/macro body does not end the
/// skip early, or — for a brace-less item like `mod testing;` — its
/// terminating `;`.
fn end_of_gated_item(lines: &[&str], start: usize) -> usize {
    let mut depth: i32 = 0;
    let mut seen_open = false;
    for (offset, line) in lines[start..].iter().enumerate() {
        seen_open |= line.contains('{');
        depth += line.matches('{').count() as i32 - line.matches('}').count() as i32;
        if seen_open && depth <= 0 {
            return start + offset + 1;
        }
        if !seen_open && line.trim_end().ends_with(';') {
            return start + offset + 1;
        }
    }
    lines.len()
}

/// The name of the item on a top-level `fn` line, `None` for anything else.
/// Indented lines are skipped, so a nested closure never re-attributes a site.
pub fn top_level_fn_name(text: &str) -> Option<&str> {
    if text.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = text
        .strip_prefix("pub(crate) ")
        .or_else(|| text.strip_prefix("pub "))
        .unwrap_or(text);
    let rest = rest.strip_prefix("async ").unwrap_or(rest);
    let rest = rest.strip_prefix("fn ")?;
    rest.split(['(', '<', ' ']).next()
}

/// The production lines of `file` inside top-level `fn name`, ending at the
/// function's own closing brace.
///
/// The brace is found as a line that is exactly `}`, which is where rustfmt
/// puts a top-level item's close. Two rules a caller would otherwise have to
/// rediscover are why this is not a depth count: a wrapped signature puts
/// `) -> T {` at column 0 without ending anything, and `'{'` and `'"'` are
/// legal char literals, so a scanner counting braces or tracking quotes reads
/// past the end of any function containing one.
///
/// Scope: a `}` at column 0 inside a multi-line raw string would end the body
/// early. `src/` holds none, and a needle is missed rather than invented.
pub fn body_of(lines: &[SourceLine], file: &str, name: &str) -> Vec<SourceLine> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in lines.iter().filter(|l| l.file == file) {
        if !inside {
            inside = top_level_fn_name(&line.text) == Some(name);
            continue;
        }
        if line.text == "}" {
            break;
        }
        out.push(line.clone());
    }
    out
}

/// The struct-literal needle for `T`, derived from `T`'s own type name rather
/// than spelled out: `repoweave::check::DoctorJsonOutput` yields
/// `DoctorJsonOutput {`. A rename moves the needle with the type.
pub fn struct_literal_needle<T: ?Sized>() -> String {
    let name = std::any::type_name::<T>();
    let unparameterized = name.split('<').next().unwrap_or(name);
    let short = unparameterized
        .rsplit("::")
        .next()
        .unwrap_or(unparameterized);
    format!("{short} {{")
}

/// Every string literal `text` passes as the first argument to `method`.
///
/// Matches `method("…")`, so the method's own definition and any
/// `method_something(` sharing the prefix are not call sites here.
pub fn string_arguments_to(text: &str, method: &str) -> Vec<String> {
    let opener = format!("{method}(\"");
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(&opener) {
        let after = &rest[at + opener.len()..];
        match after.find('"') {
            Some(end) => {
                out.push(after[..end].to_string());
                rest = &after[end..];
            }
            None => break,
        }
    }
    out
}
