//! Every spelling rwv removed refuses with one line naming what replaced it,
//! and the table that line comes from covers every verb the CHANGELOG lists as
//! removed since 0.24.

use crate::common;
use clap::CommandFactory;
use common::rwv;
use repoweave::migrate::removed_spellings::{Form, REMOVALS};

fn args_of(removal: &repoweave::migrate::removed_spellings::Removal) -> Vec<&'static str> {
    let mut args = removal.under.to_vec();
    match removal.form {
        Form::Verb => {}
        Form::Flag(flag) => {
            if args.is_empty() {
                args.push("status");
            }
            args.push(flag);
        }
        Form::Operand => args.push("x"),
    }
    args
}

#[test]
fn every_removed_spelling_refuses_naming_its_successor() {
    let plugins = common::tempdir().unwrap();
    for removal in REMOVALS {
        let args = args_of(removal);
        let out = rwv()
            .args(&args)
            .env("PATH", plugins.path())
            .current_dir(plugins.path())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {stderr}");
        let first_line = stderr.lines().next().unwrap_or_default();
        assert!(
            first_line.contains(removal.successor),
            "{args:?} must name its successor on its first line; got: {stderr}"
        );
        let token = match (removal.form, removal.under) {
            (Form::Verb, [_]) => "unknown-verb",
            _ => "inapplicable-flag",
        };
        assert!(
            stderr.contains(&format!("rwv explain {token}")),
            "{args:?} refuses as {token}; got: {stderr}"
        );
    }
}

#[test]
fn the_table_covers_every_verb_the_changelog_lists_as_removed_since_0_24() {
    let changelog = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("CHANGELOG.md"),
    )
    .unwrap();
    let since_0_24 = changelog.split("\n## 0.23.0").next().unwrap();
    let current: Vec<String> = repoweave::cli::Cli::command()
        .get_subcommands()
        .map(|sub| sub.get_name().to_owned())
        .collect();
    let plugins = ["each", "v", "myeach"];
    let never_released = ["run", "entry-point", "retire"];
    let mut missing = Vec::new();
    for piece in since_0_24.split("`rwv ").skip(1) {
        let word: String = piece
            .chars()
            .take_while(|c| c.is_ascii_lowercase() || *c == '-')
            .collect();
        let known = current.contains(&word) || plugins.contains(&word.as_str());
        let covered = REMOVALS
            .iter()
            .any(|r| r.form == Form::Verb && r.under == [word.as_str()])
            || never_released.contains(&word.as_str());
        if !word.starts_with('-')
            && !word.is_empty()
            && !known
            && !covered
            && !missing.contains(&word)
        {
            missing.push(word);
        }
    }
    assert!(
        missing.is_empty(),
        "verbs the CHANGELOG names that are neither current nor in the removed table: {missing:?}"
    );
    for verb in never_released {
        assert!(
            !REMOVALS
                .iter()
                .any(|r| r.form == Form::Verb && r.under == [verb]),
            "{verb} was in no release, so no refusal names a successor for it"
        );
    }
}

#[test]
fn no_removed_verb_is_a_current_verb() {
    let current: Vec<String> = repoweave::cli::Cli::command()
        .get_subcommands()
        .map(|sub| sub.get_name().to_owned())
        .collect();
    for removal in REMOVALS.iter().filter(|r| r.form == Form::Verb) {
        if let [only] = removal.under {
            assert!(!current.contains(&(*only).to_owned()), "{only}");
        }
    }
}

fn resolve<'a>(root: &'a clap::Command, words: &[&str]) -> Option<&'a clap::Command> {
    words.iter().try_fold(root, |cmd, word| {
        cmd.get_subcommands().find(|sub| sub.get_name() == *word)
    })
}

fn takes_flag(cmd: &clap::Command, flag: &str) -> bool {
    let long = flag.trim_start_matches("--");
    cmd.get_arguments().any(|arg| arg.get_long() == Some(long))
}

fn any_takes_flag(cmd: &clap::Command, flag: &str) -> bool {
    takes_flag(cmd, flag) || cmd.get_subcommands().any(|sub| any_takes_flag(sub, flag))
}

/// Each verb and flag a successor line names is one rwv has, so the line a
/// removed spelling prints never sends the reader to another removed one.
#[test]
fn every_successor_names_a_current_verb_and_flag() {
    let root = repoweave::cli::Cli::command();
    for removal in REMOVALS {
        let spans = removal.successor.split('`').skip(1).step_by(2);
        for span in spans {
            let words: Vec<&str> = span.split_whitespace().collect();
            match words.first() {
                Some(&"rwv") => {
                    let verb: Vec<&str> = words[1..]
                        .iter()
                        .copied()
                        .take_while(|w| !w.starts_with('<') && !w.starts_with('-'))
                        .collect();
                    let cmd = resolve(&root, &verb)
                        .unwrap_or_else(|| panic!("`{span}` names no verb rwv has"));
                    for flag in words.iter().filter(|w| w.starts_with("--")) {
                        assert!(takes_flag(cmd, flag), "`{span}`: no {flag}");
                    }
                }
                Some(flag) if flag.starts_with("--") => {
                    let known = match resolve(&root, removal.under) {
                        Some(cmd) if !removal.under.is_empty() => takes_flag(cmd, flag),
                        _ => any_takes_flag(&root, flag),
                    };
                    assert!(
                        known,
                        "`{span}` under {:?} is no flag rwv has",
                        removal.under
                    );
                }
                _ => {}
            }
        }
    }
}
