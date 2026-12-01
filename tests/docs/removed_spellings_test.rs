//! Every spelling rwv removed refuses with one line naming what replaced it,
//! and the table that line comes from covers every verb the CHANGELOG lists as
//! removed since 0.24.

use crate::common;
use clap::CommandFactory;
use common::rwv;
use repoweave::removed_spellings::{Form, REMOVALS};

fn args_of(removal: &repoweave::removed_spellings::Removal) -> Vec<&'static str> {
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
    let mut missing = Vec::new();
    for piece in since_0_24.split("`rwv ").skip(1) {
        let word: String = piece
            .chars()
            .take_while(|c| c.is_ascii_lowercase() || *c == '-')
            .collect();
        let known = current.contains(&word) || plugins.contains(&word.as_str());
        let covered = REMOVALS
            .iter()
            .any(|r| r.form == Form::Verb && r.under == [word.as_str()]);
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
    for verb in ["run", "entry-point", "retire"] {
        assert!(
            REMOVALS
                .iter()
                .any(|r| r.form == Form::Verb && r.under == [verb]),
            "{verb}"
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
