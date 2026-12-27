//! The list of differences between what a removal answers and what `judge` says
//! of it.

use crate::common::compared::{self, Difference, Raced, ALLOWED, RACED};
use std::collections::BTreeSet;

const TEST: &str = "some_test::some";

const KNOWN: Difference = Difference {
    of: "root entry",
    what: "named now",
    because: "nobody was told",
    met_by: &["another_test::another"],
};
const A_RACE: Raced = (&["a_race_test::a_race"], &[("branch", "asks now")]);

fn faults(text: &str, test: &str, met: &mut BTreeSet<(String, String)>) -> Vec<String> {
    compared::faults(text, test, met, (&[KNOWN], A_RACE))
}

fn told(events: &[&str]) -> Vec<String> {
    faults(&events.join("\n"), TEST, &mut BTreeSet::new())
}

fn a_line(of: &str, what: &str) -> String {
    let difference =
        serde_json::json!({ "of": of, "what": what, "thing": "it", "verdict": "Free" });
    serde_json::json!({ "event": "compared", "differences": [difference] }).to_string()
}

const REMOVES: &str = r#"{"event":"removes"}"#;
const BEGINS: &str = r#"{"event":"begins"}"#;
const ENDED: &str = r#"{"event":"ended"}"#;
const SAME: &str = r#"{"event":"compared","differences":[],"touched":[]}"#;

#[test]
fn a_difference_nobody_named_is_a_fault_and_one_on_the_same_thing_hides_none() {
    let line = a_line(KNOWN.of, KNOWN.what);
    assert_eq!(told(&[BEGINS, REMOVES, &line, ENDED]), [""; 0]);
    let new = a_line(KNOWN.of, "asks no more: commits");
    assert_eq!(told(&[BEGINS, REMOVES, &new, ENDED]).len(), 1);
    let (of, what) = A_RACE.1[0];
    let elsewhere = a_line(of, what);
    assert_eq!(told(&[BEGINS, REMOVES, &elsewhere, ENDED]).len(), 1);
}

#[test]
fn a_removal_nobody_compared_is_a_fault_and_one_killed_half_way_is_not() {
    assert_eq!(told(&[BEGINS, REMOVES, SAME, ENDED]), [""; 0]);
    assert_eq!(told(&[BEGINS, REMOVES]), [""; 0]);
    assert_eq!(told(&[REMOVES]).len(), 1);
    assert_eq!(told(&[BEGINS, REMOVES, ENDED]).len(), 1);
    let unplanned = |refused: bool| {
        let line =
            serde_json::json!({ "event": "compared", "unplanned": "why", "refused": refused });
        told(&[BEGINS, REMOVES, &line.to_string(), ENDED]).len()
    };
    assert_eq!((unplanned(false), unplanned(true)), (1, 0));
    let touched = r#"{"event":"compared","differences":[],"touched":["/a"]}"#;
    assert_eq!(told(&[BEGINS, REMOVES, touched, ENDED]).len(), 1);
}

#[test]
fn a_named_difference_its_test_no_longer_meets_is_a_fault() {
    let test = KNOWN.met_by[0];
    let mut met = BTreeSet::new();
    assert_eq!(faults("", test, &mut met).len(), 1);
    faults(&a_line(KNOWN.of, KNOWN.what), test, &mut met);
    assert_eq!(faults("", test, &mut met), [""; 0]);
}

#[test]
fn every_named_difference_names_a_test_that_exists() {
    let named = ALLOWED.iter().map(|known| known.met_by);
    assert!(named.clone().all(|tests| !tests.is_empty()));
    for test in named.chain([RACED.0]).flatten() {
        let (module, name) = test.split_once("::").unwrap();
        let at = format!("{}/tests/scenario/{module}.rs", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(&at).unwrap_or_else(|e| panic!("{at}: {e}"));
        assert!(text.contains(name), "{test} is gone");
    }
}
