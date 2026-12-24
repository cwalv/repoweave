//! Every `pub fn` constructor of the scenario harness's `scenarios.rs` is
//! named in the `every_scenario!` list of `scenario_harness_test.rs`, and the
//! list names nothing else: the checks over every scenario walk that list,
//! so a constructor left out of it escapes them. Both files are read as
//! text, so no scenario is built or run.

use std::collections::BTreeSet;
use std::path::PathBuf;

fn read(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn constructors(scenarios: &str) -> BTreeSet<String> {
    scenarios
        .lines()
        .filter_map(|line| line.strip_prefix("pub fn "))
        .map(|rest| rest.split('(').next().unwrap().to_owned())
        .collect()
}

/// The names the `every_scenario!` invocation lists, each with its
/// arguments dropped, and those its macro body pushes beside them.
fn walked(harness: &str) -> BTreeSet<String> {
    let body_at = harness
        .find("macro_rules! every_scenario")
        .expect("the macro");
    let list_at = harness.find("\nevery_scenario!(").expect("its invocation");
    let mut walked: BTreeSet<String> = harness[body_at..list_at]
        .split("scenarios::")
        .skip(1)
        .filter_map(|rest| rest.split('(').next())
        .filter(|name| name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .map(str::to_owned)
        .collect();
    let list = &harness[list_at + "\nevery_scenario!(".len()..];
    let mut depth = 0usize;
    let mut name = String::new();
    for c in list.chars() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => break,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                walked.insert(std::mem::take(&mut name).trim().to_owned());
            }
            _ if depth == 0 => name.push(c),
            _ => {}
        }
    }
    walked.insert(name.trim().to_owned());
    walked.remove("");
    walked
}

#[test]
fn every_scenario_constructor_is_walked() {
    let constructors = constructors(&read("tests/scenario/scenario_harness_test/scenarios.rs"));
    let walked = walked(&read("tests/scenario/scenario_harness_test.rs"));
    assert!(walked.contains("dc13_push_no_lock"), "{walked:?}");
    assert!(walked.contains("abort_after_a_carry_stop"), "{walked:?}");
    let unwalked: Vec<_> = constructors.difference(&walked).collect();
    let unknown: Vec<_> = walked.difference(&constructors).collect();
    assert!(
        unwalked.is_empty() && unknown.is_empty(),
        "constructors every_scenario! does not list: {unwalked:?}; names it lists that are no \
         constructor: {unknown:?}"
    );
}
