//! The jj engine merges three trees in one place, `src/jj/three.rs`, from a
//! base only a tree in no conflict can make.

use crate::common::src_scan::production_lines;

const ITS_PLACE: &str = "jj/three.rs";
/// Moves copies that are in conflict by design, as jj moves them; no verb asks
/// for it.
const LEFT_OUT: &str = "jj/waiting.rs";
const JJS: [&str; 5] = [
    "MergedTree::merge(",
    "merge_commit_trees",
    "rebase_commit(",
    "MergedTree::merge_no_resolve(",
    "merge_trees(",
];

#[test]
fn one_file_of_the_jj_engine_merges_three_trees() {
    let lines = production_lines();
    let sites: Vec<_> = lines
        .iter()
        .filter(|line| line.file.starts_with("jj/") && line.file != LEFT_OUT)
        .filter(|line| JJS.iter().any(|name| line.text.contains(name)))
        .collect();
    let elsewhere: Vec<String> = sites
        .iter()
        .filter(|line| line.file != ITS_PLACE)
        .map(|line| format!("{}: {}", line.site(), line.text.trim()))
        .collect();
    assert!(
        elsewhere.is_empty(),
        "ask three::merge in {ITS_PLACE}, from a base it can be made from:\n{}",
        elsewhere.join("\n")
    );
    assert_eq!(sites.len(), 1, "{ITS_PLACE} merges once: {sites:?}");
}
