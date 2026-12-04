//! A sandbox that points `HOME` at a scratch directory moves only half of
//! git's global config. When `$HOME/.gitconfig` is absent and an inherited
//! `XDG_CONFIG_HOME` names a directory holding `git/config`, `git config
//! --global` writes that file: the host's real global config, under the
//! sandbox's identity and `url.<x>.insteadOf` rewrites. So every `HOME`
//! redirect under `tests/` and `scripts/`, and in the command blocks of
//! `README.md` and `docs/`, redirects `XDG_CONFIG_HOME` or `GIT_CONFIG_GLOBAL`
//! in the same statement.
//!
//! SCOPE. In a `.rs` file, a redirect is a string literal that is exactly
//! `HOME` followed by a comma (`.env(..)`, an `(key, value)` pair,
//! `set_var`), or one that opens with `HOME=` (a printed `export` line); its
//! statement runs between the nearest `;`, `{` or `}` outside a literal or
//! comment on either side. In any other file under `tests/` or `scripts/`, and
//! on a line inside a fenced block of a markdown page, a redirect is `HOME=`
//! not continuing an identifier, or a `["HOME"] =` subscript assignment, and
//! its statement is the line. A statement satisfies the rule when it names
//! either companion variable anywhere, unsetting it included.
//!
//! RESIDUE. A redirect whose key is held in a variable, a shell redirect
//! whose companion sits on a following line, a `HOME` set by a wrapper the
//! scanned file calls, and a line-leading `#` comment are not read.

use std::path::{Path, PathBuf};

const VAR: &str = "HOME";
const COMPANIONS: [&str; 2] = ["XDG_CONFIG_HOME", "GIT_CONFIG_GLOBAL"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    RustEnvKey,
    RustPrintedAssignment,
    ScriptLine,
    DocBlockLine,
}

#[derive(Debug)]
struct Redirect {
    line: usize,
    form: Form,
    covered: bool,
}

fn names_a_companion(statement: &str) -> bool {
    COMPANIONS.iter().any(|c| statement.contains(c))
}

struct Lexed {
    literals: Vec<(usize, usize)>,
    boundaries: Vec<usize>,
}

fn lex_rust(src: &str) -> Lexed {
    let chars: Vec<(usize, char)> = src.char_indices().collect();
    let at = |i: usize| chars.get(i).map(|&(_, c)| c);
    let mut literals = Vec::new();
    let mut boundaries = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let (offset, c) = chars[i];
        match c {
            '/' if at(i + 1) == Some('/') => {
                while i < chars.len() && chars[i].1 != '\n' {
                    i += 1;
                }
            }
            '/' if at(i + 1) == Some('*') => {
                i += 2;
                while i < chars.len() && !(chars[i].1 == '*' && at(i + 1) == Some('/')) {
                    i += 1;
                }
                i += 2;
            }
            'r' if (at(i + 1) == Some('"') || at(i + 1) == Some('#'))
                && (i == 0 || !(chars[i - 1].1.is_alphanumeric() || chars[i - 1].1 == '_')) =>
            {
                let mut j = i + 1;
                let mut hashes = 0;
                while at(j) == Some('#') {
                    hashes += 1;
                    j += 1;
                }
                if at(j) != Some('"') {
                    i += 1;
                    continue;
                }
                let start = j + 1;
                let mut k = start;
                'scan: while k < chars.len() {
                    if chars[k].1 == '"' && (1..=hashes).all(|h| at(k + h) == Some('#')) {
                        break 'scan;
                    }
                    k += 1;
                }
                literals.push((offset_of(&chars, start, src), offset_of(&chars, k, src)));
                i = k + 1 + hashes;
                continue;
            }
            '"' => {
                let start = i + 1;
                let mut k = start;
                while k < chars.len() && chars[k].1 != '"' {
                    if chars[k].1 == '\\' {
                        k += 1;
                    }
                    k += 1;
                }
                literals.push((offset_of(&chars, start, src), offset_of(&chars, k, src)));
                i = k + 1;
                continue;
            }
            '\'' => {
                if at(i + 1) == Some('\\') {
                    let mut k = i + 2;
                    while k < chars.len() && chars[k].1 != '\'' {
                        k += 1;
                    }
                    i = k + 1;
                    continue;
                }
                if at(i + 2) == Some('\'') {
                    i += 3;
                    continue;
                }
            }
            ';' | '{' | '}' => boundaries.push(offset),
            _ => {}
        }
        i += 1;
    }
    Lexed {
        literals,
        boundaries,
    }
}

fn offset_of(chars: &[(usize, char)], i: usize, src: &str) -> usize {
    chars.get(i).map_or(src.len(), |&(o, _)| o)
}

fn rust_redirects(src: &str) -> Vec<Redirect> {
    let lexed = lex_rust(src);
    let printed = format!("{VAR}=");
    let mut found = Vec::new();
    for &(start, end) in &lexed.literals {
        let content = &src[start..end];
        let after = src[(end + 1).min(src.len())..].trim_start();
        let form = if content == VAR && after.starts_with(',') {
            Form::RustEnvKey
        } else if content.starts_with(&printed) {
            Form::RustPrintedAssignment
        } else {
            continue;
        };
        let from = lexed
            .boundaries
            .iter()
            .rev()
            .find(|&&b| b < start)
            .map_or(0, |b| b + 1);
        let to = lexed
            .boundaries
            .iter()
            .find(|&&b| b > end)
            .copied()
            .unwrap_or(src.len());
        found.push(Redirect {
            line: src[..start].matches('\n').count() + 1,
            form,
            covered: names_a_companion(&src[from..to]),
        });
    }
    found
}

fn line_redirects(line: &str) -> bool {
    if line.trim_start().starts_with('#') {
        return false;
    }
    let assignment = format!("{VAR}=");
    let keyword = line.match_indices(&assignment).any(|(i, _)| {
        line[..i]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
    });
    let subscript = ['"', '\''].iter().any(|q| {
        let key = format!("[{q}{VAR}{q}]");
        line.match_indices(&key).any(|(i, _)| {
            let rest = line[i + key.len()..].trim_start();
            rest.starts_with('=') && !rest.starts_with("==")
        })
    });
    keyword || subscript
}

fn script_redirects(src: &str, form: Form) -> Vec<Redirect> {
    let mut in_block = form != Form::DocBlockLine;
    let mut found = Vec::new();
    for (n, line) in src.lines().enumerate() {
        if form == Form::DocBlockLine && line.trim_start().starts_with("```") {
            in_block = !in_block;
            continue;
        }
        if in_block && line_redirects(line) {
            found.push(Redirect {
                line: n + 1,
                form,
                covered: names_a_companion(line),
            });
        }
    }
    found
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            walk(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn redirects_in_tree(root: &Path) -> Vec<(PathBuf, Redirect)> {
    let mut files = Vec::new();
    for dir in ["tests", "scripts"] {
        walk(&root.join(dir), &mut files);
    }
    let mut docs = vec![root.join("README.md")];
    walk(&root.join("docs"), &mut docs);
    let mut found = Vec::new();
    for path in files {
        let Ok(src) = std::fs::read_to_string(&path) else {
            continue;
        };
        let redirects = if path.extension().is_some_and(|e| e == "rs") {
            rust_redirects(&src)
        } else {
            script_redirects(&src, Form::ScriptLine)
        };
        found.extend(redirects.into_iter().map(|r| (path.clone(), r)));
    }
    for path in docs {
        if path.extension().is_none_or(|e| e != "md") {
            continue;
        }
        let src = std::fs::read_to_string(&path).unwrap();
        let redirects = script_redirects(&src, Form::DocBlockLine);
        found.extend(redirects.into_iter().map(|r| (path.clone(), r)));
    }
    found
}

#[test]
fn every_home_redirect_also_redirects_git_global_config() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let found = redirects_in_tree(&root);
    for form in [
        Form::RustEnvKey,
        Form::RustPrintedAssignment,
        Form::ScriptLine,
        Form::DocBlockLine,
    ] {
        assert!(
            found.iter().any(|(_, r)| r.form == form),
            "the scan read no {form:?} redirect; its parser no longer sees the tree"
        );
    }
    let bare: Vec<String> = found
        .iter()
        .filter(|(_, r)| !r.covered)
        .map(|(path, r)| {
            format!(
                "{}:{} ({:?})",
                path.strip_prefix(&root).unwrap().display(),
                r.line,
                r.form
            )
        })
        .collect();
    assert!(
        bare.is_empty(),
        "HOME redirected without XDG_CONFIG_HOME or GIT_CONFIG_GLOBAL in the same statement:\n{}",
        bare.join("\n")
    );
}

fn verdicts(found: &[Redirect]) -> Vec<(Form, bool)> {
    found.iter().map(|r| (r.form, r.covered)).collect()
}

#[test]
fn a_rust_env_key_is_read_per_statement() {
    let src = "fn f() {\n\
        let a = git().env(\"HOME\", &h).env(\"XDG_CONFIG_HOME\", h.join(\".config\")).output();\n\
        let b = git().env(\"HOME\", &h).arg(\"{\").output();\n\
        run(&[(\"HOME\", h)], &[\"GIT_CONFIG_GLOBAL\"]);\n\
        let c = std::env::var(\"HOME\");\n\
        }\n";
    let found = rust_redirects(src);
    assert_eq!(
        verdicts(&found),
        [
            (Form::RustEnvKey, true),
            (Form::RustEnvKey, false),
            (Form::RustEnvKey, true),
        ]
    );
    assert_eq!(found[1].line, 3);
}

#[test]
fn a_printed_assignment_is_read_across_its_whole_expression() {
    let covered = "fn f() -> Vec<String> {\n    vec![\n        format!(\"HOME={}\", h),\n        format!(\"XDG_CONFIG_HOME={}\", c),\n    ]\n}\n";
    let bare = "fn f() -> Vec<String> {\n    vec![format!(\"SANDBOX={}\", s), format!(\"HOME={}\", h)]\n}\n";
    assert_eq!(
        verdicts(&rust_redirects(covered)),
        [(Form::RustPrintedAssignment, true)]
    );
    assert_eq!(
        verdicts(&rust_redirects(bare)),
        [(Form::RustPrintedAssignment, false)]
    );
}

#[test]
fn a_literal_inside_a_comment_or_another_literal_is_not_a_redirect() {
    let src = "// cmd.env(\"HOME\", h);\nconst FIXTURE: &str = r#\"cmd.env(\"HOME\", h);\"#;\nconst KEY: &str = \"HOME\";\n";
    assert!(rust_redirects(src).is_empty(), "{:?}", rust_redirects(src));
}

#[test]
fn a_script_line_is_read_on_its_own() {
    let src = "export HOME=$S/home && mkdir -p $HOME\n\
        export HOME=$S/home XDG_CONFIG_HOME=$S/home/.config\n\
        RUSTUP_HOME=$c/rustup rustup show\n\
        # HOME=$S/home is how the old block read\n\
        env[\"HOME\"] = self.home\n\
        env.update(HOME=self.home, GIT_CONFIG_GLOBAL=self.home + \"/g\")\n\
        if env['HOME'] == x: pass\n";
    let found = script_redirects(src, Form::ScriptLine);
    assert_eq!(
        verdicts(&found),
        [
            (Form::ScriptLine, false),
            (Form::ScriptLine, true),
            (Form::ScriptLine, false),
            (Form::ScriptLine, true),
        ]
    );
    assert_eq!(
        found.iter().map(|r| r.line).collect::<Vec<_>>(),
        [1, 2, 5, 6]
    );
}

#[test]
fn a_doc_page_is_read_only_inside_its_fenced_blocks() {
    let src = "Set HOME=$S/home in prose.\n\n```bash\nexport HOME=$S/home && mkdir -p $HOME\n```\n\nAfter the block, HOME=x again.\n";
    let found = script_redirects(src, Form::DocBlockLine);
    assert_eq!(verdicts(&found), [(Form::DocBlockLine, false)]);
    assert_eq!(found[0].line, 4);
}
