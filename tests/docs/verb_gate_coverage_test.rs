//! The verb-vs-composition joint walks every verb the CLI has through the
//! gate, names no verb the CLI lacks, and rejects no verb the CLI has.

use clap::CommandFactory;
use repoweave::cli::Cli;
use std::collections::BTreeSet;
use std::path::Path;

const PAGE: &str = "docs/explanation/joints/verb-vs-composition.md";
const WALK: &str = "## Walking the existing verbs";
const REJECTED: &str = "### Rejected";

fn page() -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(PAGE)).unwrap()
}

/// Every command path that runs on its own: a verb with no sub-verbs, or a
/// sub-verb.
fn leaves() -> BTreeSet<String> {
    fn walk(command: &clap::Command, path: &[&str], into: &mut BTreeSet<String>) {
        let subs: Vec<&clap::Command> = command
            .get_subcommands()
            .filter(|sub| sub.get_name() != "help")
            .collect();
        if subs.is_empty() && !path.is_empty() {
            into.insert(path.join(" "));
        }
        for sub in subs {
            let mut deeper = path.to_vec();
            deeper.push(sub.get_name());
            walk(sub, &deeper, into);
        }
    }
    let mut into = BTreeSet::new();
    walk(&Cli::command(), &[], &mut into);
    into
}

/// The `rwv ...` spans in backticks in `text`, each as its command path:
/// flags and placeholders dropped.
fn named(text: &str) -> Vec<String> {
    text.split('`')
        .skip(1)
        .step_by(2)
        .filter_map(|span| span.strip_prefix("rwv "))
        .map(|rest| {
            rest.split_whitespace()
                .take_while(|word| !word.starts_with('-') && !word.starts_with('<'))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

fn section<'a>(text: &'a str, heading: &str) -> &'a str {
    let start = text
        .find(heading)
        .unwrap_or_else(|| panic!("{PAGE} has no `{heading}`"));
    let body = &text[start + heading.len()..];
    let level = heading.split(' ').next().unwrap();
    let end = body
        .match_indices('\n')
        .map(|(at, _)| at + 1)
        .find(|&at| {
            body[at..].split(' ').next().is_some_and(|hashes| {
                !hashes.is_empty()
                    && hashes.chars().all(|c| c == '#')
                    && hashes.len() <= level.len()
            })
        })
        .unwrap_or(body.len());
    &body[..end]
}

#[test]
fn every_verb_has_a_gate_section_and_every_section_names_a_verb() {
    let text = page();
    let walked: BTreeSet<String> = section(&text, WALK)
        .lines()
        .filter(|line| line.starts_with("### "))
        .flat_map(named)
        .collect();
    let leaves = leaves();
    let unwalked: Vec<&String> = leaves
        .iter()
        .filter(|leaf| !walked.contains(*leaf))
        .collect();
    assert!(
        unwalked.is_empty(),
        "{PAGE}: give each verb a `###` section under `{WALK}` that argues it through the \
         gate: {unwalked:?}"
    );
    let groups: BTreeSet<String> = leaves
        .iter()
        .flat_map(|leaf| {
            let words: Vec<&str> = leaf.split(' ').collect();
            (1..=words.len()).map(move |n| words[..n].join(" "))
        })
        .collect();
    let stale: Vec<&String> = walked
        .iter()
        .filter(|verb| !groups.contains(*verb))
        .collect();
    assert!(
        stale.is_empty(),
        "{PAGE}: a section names a verb the CLI does not have: {stale:?}"
    );
}

#[test]
fn no_rejected_verb_is_a_verb() {
    let text = page();
    let rejected = named(section(&text, REJECTED));
    assert!(
        rejected.iter().any(|verb| verb == "run"),
        "{PAGE}: `{REJECTED}` lists the verbs that fail the gate: {rejected:?}"
    );
    let top: BTreeSet<String> = Cli::command()
        .get_subcommands()
        .map(|sub| sub.get_name().to_owned())
        .collect();
    let admitted: Vec<&String> = rejected.iter().filter(|verb| top.contains(*verb)).collect();
    assert!(
        admitted.is_empty(),
        "a verb {PAGE} rejects is a verb of the CLI: {admitted:?}"
    );
}
