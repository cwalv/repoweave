//! Every command a test spawns starts from a cleared environment plus an
//! allowlist, never from the environment of the machine running the suite.
//! The owners are `tests/common/cleared_env.rs` for the integration suite and
//! `src/test_env.rs` for unit tests; everything else goes through them or
//! clears the environment itself.
//!
//! SCOPE. Every `.rs` file under `tests/`, and every `#[cfg(test)]` item under
//! `src/`. A construction is `Command::new(` not continuing an identifier, or
//! `Command::cargo_bin(`, outside a comment and outside a string or character
//! literal. It is cleared when its statement names `env_clear`,
//! `cleared_env::` or `test_env::`; the statement runs from the line after the
//! last one ending in `;`, `{` or `}` to the first ending in `;`.
//!
//! RESIDUE. A statement longer than the window is read on the window alone; a
//! `src/` test region is read without the lines before it, so a literal opened
//! above one is not seen opening; a command built by a crate outside this
//! repository, and one production code builds while a test runs, are not
//! constructions this reads. Under a unit test the latter's git goes through
//! `GitCommand::new`, which clears under `cfg(test)`. Under an integration
//! test that calls the library in-process, such as an integration's
//! `activate_hook`, the library is built without `cfg(test)` and its git and
//! tools inherit the test process's environment.
//!
//! The second scan holds that such a command starts its program by path, never
//! by a bare name (`tests/common/by_path.rs` says why), and that it starts the
//! one its own `PATH` has: `Command::new` is never given one, and a
//! `PATH` set on a command the helpers made for a name goes to `command_on`.
//! It reads the command's statement and, for one bound by `let`, each later
//! statement of its block that names it. It does not see a name held in a
//! variable, a `PATH` in a list given to `envs`, or a command another function
//! returned, except `common::git()`.

use crate::common::cleared_env;
use crate::common::src_scan;
use std::path::{Path, PathBuf};

const OWNERS: [&str; 3] = [
    "tests/common/by_path.rs",
    "tests/common/cleared_env.rs",
    "src/test_env.rs",
];
const CLEARING: [&str; 3] = ["env_clear", "cleared_env::", "test_env::"];
const STATEMENT_WINDOW: usize = 40;

/// `lines` with every comment removed and every string and character
/// literal's contents blanked, reading literals and block comments across
/// lines.
fn masked(lines: &[&str]) -> Vec<String> {
    enum In {
        Code,
        Str,
        Raw(usize),
        Block,
    }
    let mut state = In::Code;
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        let chars: Vec<char> = line.chars().collect();
        let mut text = String::with_capacity(line.len());
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let next = chars.get(i + 1).copied();
            match state {
                In::Block => {
                    if c == '*' && next == Some('/') {
                        state = In::Code;
                        i += 1;
                    }
                }
                In::Str => match c {
                    '\\' => i += 1,
                    '"' => {
                        state = In::Code;
                        text.push('"');
                    }
                    _ => text.push('_'),
                },
                In::Raw(hashes) => {
                    if c == '"' && (1..=hashes).all(|h| chars.get(i + h) == Some(&'#')) {
                        state = In::Code;
                        text.push('"');
                        i += hashes;
                    } else {
                        text.push('_');
                    }
                }
                In::Code => match c {
                    '/' if next == Some('/') => break,
                    '/' if next == Some('*') => {
                        state = In::Block;
                        i += 1;
                    }
                    '"' => {
                        state = In::Str;
                        text.push('"');
                    }
                    'r' if !text
                        .chars()
                        .next_back()
                        .is_some_and(|p| p.is_alphanumeric() || p == '_')
                        && matches!(next, Some('"') | Some('#')) =>
                    {
                        let hashes = chars[i + 1..].iter().take_while(|&&h| h == '#').count();
                        if chars.get(i + 1 + hashes) == Some(&'"') {
                            state = In::Raw(hashes);
                            text.push('"');
                            i += 1 + hashes;
                        } else {
                            text.push(c);
                        }
                    }
                    '\'' if next == Some('\\') => {
                        let close = chars[i + 2..].iter().position(|&q| q == '\'');
                        text.push_str("'_'");
                        i += 2 + close.unwrap_or(0);
                    }
                    '\'' if chars.get(i + 2) == Some(&'\'') => {
                        text.push_str("'_'");
                        i += 2;
                    }
                    _ => text.push(c),
                },
            }
            i += 1;
        }
        out.push(text);
    }
    out
}

fn constructs(code: &str) -> bool {
    code.contains("Command::cargo_bin(")
        || code.match_indices("Command::new(").any(|(i, _)| {
            code[..i]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
        })
}

fn ends_a_statement(code: &str) -> bool {
    code.trim_end().ends_with([';', '{', '}'])
}

/// The lines of the statement line `i` of `code` is in.
fn statement_around(code: &[String], i: usize) -> std::ops::RangeInclusive<usize> {
    let start = (0..i)
        .rev()
        .take(STATEMENT_WINDOW)
        .find(|&j| ends_a_statement(&code[j]))
        .map_or(i.saturating_sub(STATEMENT_WINDOW), |j| j + 1);
    let end = (i..code.len())
        .take(STATEMENT_WINDOW)
        .find(|&j| code[j].trim_end().ends_with(';'))
        .unwrap_or((i + STATEMENT_WINDOW).min(code.len() - 1));
    start..=end
}

/// The 1-based lines of `lines` holding a construction whose statement does
/// not clear the environment.
fn uncleared(lines: &[&str]) -> Vec<usize> {
    let code = masked(lines);
    let mut found = Vec::new();
    for (i, line) in code.iter().enumerate() {
        if !constructs(line) {
            continue;
        }
        let statement = code[statement_around(&code, i)].join("\n");
        if !CLEARING.iter().any(|token| statement.contains(token)) {
            found.push(i + 1);
        }
    }
    found
}

fn construction_count(lines: &[&str]) -> usize {
    masked(lines).iter().filter(|line| constructs(line)).count()
}

/// Whether `line` gives `call`, which ends in `(`, a literal that is a bare
/// program name.
fn names_a_program(line: &str, code: &str, call: &str) -> bool {
    code.contains(&format!("{call}\""))
        && line
            .split(&format!("{call}\""))
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .any(|name| !name.contains(['/', '\\']))
}

fn calls_git_helper(code: &str) -> bool {
    let inside_a_name = |c: char| c.is_alphanumeric() || "_.:".contains(c);
    code.match_indices("git()").any(|(i, _)| {
        let before = &code[..i];
        before.ends_with("common::")
            || !(before.ends_with("fn ") || before.ends_with(inside_a_name))
    })
}

/// The name a statement starting at `line` binds, where it is a `let`.
fn bound(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix("let ")?;
    let rest = rest.strip_prefix("mut ").unwrap_or(rest);
    rest.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .next()
}

fn has_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|found| found == word)
}

/// The 1-based lines of `lines` holding a command that starts a program by
/// its bare name, or one the helpers looked up on a `PATH` that the command
/// does not keep.
fn started_by_name(lines: &[&str]) -> Vec<usize> {
    let code = masked(lines);
    let sets_path = |j: usize| lines[j].contains("\"PATH\"") && code[j].contains("\"____\"");
    let indent = |j: usize| code[j].len() - code[j].trim_start().len();
    let mut found = Vec::new();
    for i in 0..lines.len() {
        if names_a_program(lines[i], &code[i], "Command::new(") {
            found.push(i + 1);
            continue;
        }
        let looked_up =
            names_a_program(lines[i], &code[i], "_env::command(") || calls_git_helper(&code[i]);
        if !looked_up {
            continue;
        }
        let statement = statement_around(&code, i);
        let (start, end) = (*statement.start(), *statement.end());
        let block_end = (i + 1..code.len())
            .find(|&j| code[j].trim_start().starts_with('}') && indent(j) < indent(start))
            .unwrap_or(code.len());
        let moved = statement.clone().any(|j| j < block_end && sets_path(j))
            || bound(&code[start]).is_some_and(|name| {
                (end + 1..block_end).filter(|&j| sets_path(j)).any(|j| {
                    let (from, to) = statement_around(&code, j).into_inner();
                    has_word(&code[from..block_end.min(to + 1)].join("\n"), name)
                })
            });
        if moved {
            found.push(i + 1);
        }
    }
    found
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            walk(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

struct Census {
    constructions: usize,
    uncleared: Vec<String>,
    started_by_name: Vec<String>,
}

fn census(root: &Path) -> Census {
    let mut constructions = 0;
    let mut uncleared_sites = Vec::new();
    let mut by_name = Vec::new();
    let mut files = Vec::new();
    walk(&root.join("tests"), &mut files);
    files.sort();
    for path in files {
        let rel = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if OWNERS.contains(&rel.as_str()) {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        constructions += construction_count(&lines);
        let site = |n: usize| format!("{rel}:{n}");
        uncleared_sites.extend(uncleared(&lines).into_iter().map(site));
        by_name.extend(started_by_name(&lines).into_iter().map(site));
    }
    let mut by_file: std::collections::BTreeMap<String, Vec<src_scan::SourceLine>> =
        std::collections::BTreeMap::new();
    for line in src_scan::test_region_lines() {
        by_file.entry(line.file.clone()).or_default().push(line);
    }
    for (file, lines) in by_file {
        let rel = format!("src/{file}");
        if OWNERS.contains(&rel.as_str()) {
            continue;
        }
        let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
        constructions += construction_count(&texts);
        let site = |n: usize| format!("{rel}:{}", lines[n - 1].line);
        uncleared_sites.extend(uncleared(&texts).into_iter().map(site));
        by_name.extend(started_by_name(&texts).into_iter().map(site));
    }
    Census {
        constructions,
        uncleared: uncleared_sites,
        started_by_name: by_name,
    }
}

#[test]
fn every_command_a_test_spawns_starts_from_a_cleared_environment() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let census = census(&root);
    assert!(
        census.constructions > 0,
        "the scan read no construction; its matcher no longer sees the tree"
    );
    assert!(
        census.uncleared.is_empty(),
        "commands built from the inherited environment; spawn them through \
         common::cleared_env (src: crate::test_env) or call env_clear() in the \
         same statement:\n{}",
        census.uncleared.join("\n")
    );
}

#[test]
fn no_command_a_test_spawns_starts_its_program_by_a_bare_name() {
    let census = census(&PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    assert!(
        census.started_by_name.is_empty(),
        "each of these forks the whole test, or starts another program than its own PATH has; \
         take common::cleared_env::command (src: crate::test_env), and command_on where the \
         command has a PATH of its own:\n{}",
        census.started_by_name.join("\n")
    );
}

#[test]
fn a_bare_name_is_seen_in_its_statement_and_a_path_set_on_it_later() {
    let lines = [
        "fn f() {",
        "    let a = Command::new(\"git\").env_clear().output();",
        "    let b = Command::new(\"/bin/sh\").env_clear().env(\"PATH\", p).output();",
        "    let c = cleared_env::command(\"git\").output();",
        "    let d = cleared_env::command(\"git\")",
        "        .env(\"PATH\", p)",
        "        .output();",
        "    let mut e = common::git();",
        "    e.arg(\"x\");",
        "    e.env(\"PATH\", p);",
        "    let mut g = test_env::command(\"sh\");",
        "    rwv().env(\"PATH\", p).output();",
        "    let h = cleared_env::command_on(p, \"git\").output();",
        "    let i = \"cleared_env::command(\\\"git\\\").env(\\\"PATH\\\", p)\";",
        "    git()",
        "        .env(\"PATH\", p)",
        "        .output()",
        "}",
        "fn k() {",
        "    g.env(\"PATH\", p);",
        "}",
    ];
    assert_eq!(started_by_name(&lines), [2, 5, 8, 15]);
}

#[cfg(unix)]
#[test]
fn a_program_is_started_by_the_path_its_own_path_has_for_it() {
    let named = |command: &std::process::Command| PathBuf::from(command.get_program());
    assert!(named(&crate::common::git()).is_absolute());
    assert_eq!(
        named(&cleared_env::command("/bin/sh")),
        Path::new("/bin/sh")
    );
    let nowhere = "rwv-none";
    assert_eq!(named(&cleared_env::command(nowhere)), Path::new(nowhere));

    let dir = crate::common::tempdir().unwrap();
    let own = dir.path().join("git");
    crate::common::write_executable(&own, "#!/bin/sh\necho \"own $PATH\"\n");
    let path = dir.path().to_str().unwrap();
    let mut git = cleared_env::command_on(path, "git");
    assert_eq!(named(&git), own);
    let said = String::from_utf8(git.output().unwrap().stdout).unwrap();
    assert_eq!(said, format!("own {path}\n"));

    let relative_first = format!("bin:{path}");
    assert_eq!(
        named(&cleared_env::command_on(relative_first, "git")),
        Path::new("git")
    );

    let told = cleared_env::command("sh").args(["-c", "echo $0"]).output();
    assert_eq!(told.unwrap().stdout, b"sh\n");
}

#[cfg(unix)]
#[test]
fn a_spawned_command_inherits_nothing_outside_the_allowlist() {
    let shown = crate::common::cleared_env::command("env").output().unwrap();
    let names: Vec<String> = String::from_utf8_lossy(&shown.stdout)
        .lines()
        .filter_map(|line| line.split_once('=').map(|(name, _)| name.to_owned()))
        .collect();
    let expected_extra = [
        "PATH",
        "HOME",
        "USERPROFILE",
        "XDG_CONFIG_HOME",
        "APPDATA",
        "LOCALAPPDATA",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "GIT_CONFIG_SYSTEM",
        "GIT_CONFIG_NOSYSTEM",
        "GIT_TERMINAL_PROMPT",
        "GIT_EDITOR",
        "GIT_SEQUENCE_EDITOR",
        "RUSTC_WRAPPER",
        cleared_env::FSYNC_SWITCH,
    ];
    let stray: Vec<&String> = names
        .iter()
        .filter(|name| {
            !cleared_env::passes_through(std::ffi::OsStr::new(name.as_str()))
                && !expected_extra.contains(&name.as_str())
                && !cleared_env::TOOL_CACHES.iter().any(|(var, _)| var == name)
                && !name.starts_with("GIT_CONFIG_KEY_")
                && !name.starts_with("GIT_CONFIG_VALUE_")
                && name.as_str() != "GIT_CONFIG_COUNT"
                && name.as_str() != "PWD"
                && name.as_str() != "SHLVL"
                && name.as_str() != "_"
        })
        .collect();
    assert!(
        names.iter().any(|name| name == "HOME"),
        "env printed nothing readable: {shown:?}"
    );
    assert!(
        stray.is_empty(),
        "inherited outside the allowlist: {stray:?}"
    );
}

#[test]
fn a_spawned_git_commits_as_the_test_identity_whatever_the_host_configures() {
    let out = crate::common::git()
        .args(["var", "GIT_AUTHOR_IDENT"])
        .output()
        .unwrap();
    let ident = String::from_utf8_lossy(&out.stdout);
    let (name, email) = cleared_env::TEST_IDENTITY;
    assert!(ident.starts_with(&format!("{name} <{email}>")), "{ident}");
}

#[test]
fn the_unit_suites_allowlist_is_the_integration_suites() {
    let src =
        std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/test_env.rs"))
            .unwrap();
    let listed = |name: &str| -> Vec<String> {
        let start = src
            .find(&format!("const {name}: &[&str] = &["))
            .unwrap_or_else(|| panic!("src/test_env.rs declares no {name}"));
        let body = &src[start..];
        let body = &body[body.find('[').unwrap() + 1..];
        let body = &body[body.find('[').unwrap() + 1..body.find("];").unwrap()];
        body.split(',')
            .map(|item| item.trim().trim_matches('"').to_owned())
            .filter(|item| !item.is_empty())
            .collect()
    };
    assert_eq!(listed("PASSED_THROUGH"), cleared_env::PASSED_THROUGH);
    let (name, email) = cleared_env::TEST_IDENTITY;
    assert!(
        src.contains(&format!("(\"{name}\", \"{email}\")")),
        "src/test_env.rs names another identity"
    );
}

#[test]
fn a_construction_is_cleared_only_by_its_own_statement() {
    let lines = [
        "let a = Command::new(\"git\").env_clear().arg(\"x\").output();",
        "let b = std::process::Command::new(\"git\")",
        "    .arg(\"x\")",
        "    .output();",
        "let c = crate::common::cleared_env::command(\"git\");",
        "let d = Command::new(\"sh\");",
        "d.env_clear();",
        "let e = GitCommand::new();",
        "// let f = Command::new(\"git\");",
        "let g = \"Command::new(\\\"git\\\")\";",
        "let h = assert_cmd::Command::cargo_bin(\"rwv\").unwrap();",
    ];
    assert_eq!(uncleared(&lines), [2, 6, 11]);
}

#[test]
fn a_statement_is_read_from_its_start_and_a_literal_across_its_lines() {
    let lines = [
        "fn rwv() -> assert_cmd::Command {",
        "    let mut cmd = cleared_env::cleared_assert(",
        "        assert_cmd::Command::cargo_bin(\"rwv\").unwrap(),",
        "    );",
        "    let fixture = \"first line",
        "        let _ = std::process::Command::new(\\\"git\\\");",
        "    last line\";",
        "    let raw = r#\"",
        "        Command::new(\"git\")",
        "    \"#;",
        "    let bare = Command::new(\"git\");",
        "    cmd",
        "}",
    ];
    assert_eq!(uncleared(&lines), [11]);
}

#[test]
fn rwv_publish_fsyncs_are_off_in_a_cleared_environment_unless_the_process_holds_a_value() {
    let home = std::path::Path::new("/home");
    let value = |parent: &[(std::ffi::OsString, std::ffi::OsString)]| {
        cleared_env::allowed_env_from(parent, home)
            .into_iter()
            .find(|(name, _)| name == cleared_env::FSYNC_SWITCH)
            .map(|(_, value)| value)
    };
    assert_eq!(value(&[]), Some("0".into()));
    assert_eq!(
        value(&[(cleared_env::FSYNC_SWITCH.into(), "1".into())]),
        Some("1".into())
    );
}

#[test]
fn the_unit_suites_cleared_environment_names_the_same_fsync_switch() {
    let src =
        std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/test_env.rs"))
            .unwrap();
    assert!(src.contains(&format!("\"{}\".into()", cleared_env::FSYNC_SWITCH)));
}

/// The switch lives in the `test-pause` build alone: the build every release
/// makes carries no read of an `RWV_TEST_` variable
/// (`tests/test_pause_build`), and no source outside `src/test_pause.rs`
/// spells it.
#[test]
fn the_fsync_switch_is_read_in_one_place_behind_the_test_pause_feature() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&root, &mut files);
    let mut readers: Vec<_> = files
        .iter()
        .filter(|file| {
            std::fs::read_to_string(file)
                .unwrap()
                .contains(&format!("\"{}\"", cleared_env::FSYNC_SWITCH))
        })
        .map(|file| file.strip_prefix(&root).unwrap().to_owned())
        .collect();
    readers.sort();
    assert_eq!(
        readers,
        [PathBuf::from("test_env.rs"), PathBuf::from("test_pause.rs")],
        "the switch is read only by test_pause and set only by test_env"
    );
    let pause = std::fs::read_to_string(root.join("test_pause.rs")).unwrap();
    let reader = pause
        .split("pub(crate) fn fsync_skipped")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("test_pause reads the switch");
    assert!(
        reader.contains("#[cfg(feature = \"test-pause\")]")
            && reader.contains("#[cfg(not(feature = \"test-pause\"))]\n    false"),
        "{reader}"
    );
}
