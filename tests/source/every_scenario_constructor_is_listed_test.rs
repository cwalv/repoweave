//! A scenario constructor in `scenarios.rs` is in the list the scenario binary
//! walks, read from both sources so that nothing has to run a scenario.

use std::collections::BTreeSet;
use std::path::Path;

fn read(relative: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The scenarios named by the arguments of the `every_scenario!` call: one
/// entry per top-level comma, counted by its leading name whatever arguments
/// it is given.
fn listed(harness: &str) -> BTreeSet<String> {
    let call = "\nevery_scenario!(";
    let start = harness
        .find(call)
        .expect("the harness calls every_scenario!")
        + call.len();
    let mut depth = 1usize;
    let mut end = start;
    for (offset, c) in harness[start..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    end = start + offset;
                    break;
                }
            }
            _ => {}
        }
    }
    assert_eq!(depth, 0, "every_scenario! is not closed");
    let mut entries = Vec::new();
    let mut depth = 0usize;
    let mut entry = String::new();
    for c in harness[start..end].chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if c == ',' && depth == 0 {
            entries.push(std::mem::take(&mut entry));
        } else {
            entry.push(c);
        }
    }
    entries.push(entry);
    entries
        .iter()
        .map(|e| e.trim())
        .filter(|e| !e.is_empty())
        .map(|e| e.split('(').next().unwrap().trim().to_owned())
        .collect()
}

/// The `pub fn` constructors of `scenarios.rs`, less those a `#[cfg(unix)]`
/// leaves out of this build.
fn constructors(scenarios: &str) -> BTreeSet<String> {
    let mut unix_only = false;
    let mut found = BTreeSet::new();
    for line in scenarios.lines() {
        if let Some(rest) = line.strip_prefix("pub fn ") {
            if cfg!(unix) || !unix_only {
                found.insert(rest.split('(').next().unwrap().to_owned());
            }
        }
        unix_only = line == "#[cfg(unix)]";
    }
    found
}

#[test]
fn every_scenario_constructor_is_in_the_list_the_scenario_binary_walks() {
    let listed = listed(&read("tests/scenario/scenario_harness_test.rs"));
    let constructors = constructors(&read("tests/scenario/scenario_harness_test/scenarios.rs"));
    assert!(listed.contains("dc13_push_no_lock"), "{listed:?}");
    let missing: Vec<_> = constructors.difference(&listed).collect();
    let unknown: Vec<_> = listed.difference(&constructors).collect();
    assert!(
        missing.is_empty() && unknown.is_empty(),
        "constructors the list leaves out: {missing:?}; listed names with no constructor: {unknown:?}"
    );
}
