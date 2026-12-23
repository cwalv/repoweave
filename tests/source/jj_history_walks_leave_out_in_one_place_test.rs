//! What some commits reach and others do not is asked in one place of the jj
//! engine, `src/jj/reach.rs`, whose tests hold its answers against git's.

use crate::common::src_scan::{production_lines, test_region_lines};

const LEAVES_OUT: &str = "with_hidden";
const ITS_PLACE: &str = "jj/reach.rs";

#[test]
fn one_function_of_the_jj_engine_leaves_out_what_a_commit_reaches() {
    let sites: Vec<_> = production_lines()
        .into_iter()
        .chain(test_region_lines())
        .filter(|line| line.file.starts_with("jj/") && line.text.contains(LEAVES_OUT))
        .collect();
    let elsewhere: Vec<String> = sites
        .iter()
        .filter(|line| line.file != ITS_PLACE)
        .map(|line| format!("{}: {}", line.site(), line.text.trim()))
        .collect();
    assert!(
        elsewhere.is_empty(),
        "ask reach::beyond in {ITS_PLACE}:\n{}",
        elsewhere.join("\n")
    );
    assert_eq!(sites.len(), 1, "{ITS_PLACE} asks once: {sites:?}");
}
