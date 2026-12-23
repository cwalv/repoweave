//! What some commits reach and others do not, and which commits two of them
//! share, is asked in one place of the jj engine, `src/jj/reach.rs`, whose tests
//! hold its answers against git's.

use crate::common::src_scan::{production_lines, test_region_lines};

/// gix's names for each question, and what to ask instead.
const ASKED_ONCE: [(&[&str], &str); 2] = [
    (&["with_hidden"], "reach::beyond"),
    (
        &[".merge_base(", ".merge_base_", ".merge_bases_"],
        "reach::merge_bases",
    ),
];
const ITS_PLACE: &str = "jj/reach.rs";

#[test]
fn one_file_of_the_jj_engine_asks_gix_what_a_commit_reaches() {
    let lines: Vec<_> = production_lines()
        .into_iter()
        .chain(test_region_lines())
        .filter(|line| line.file.starts_with("jj/"))
        .collect();
    for (gixs, instead) in ASKED_ONCE {
        let sites: Vec<_> = lines
            .iter()
            .filter(|line| gixs.iter().any(|name| line.text.contains(name)))
            .collect();
        let elsewhere: Vec<String> = sites
            .iter()
            .filter(|line| line.file != ITS_PLACE)
            .map(|line| format!("{}: {}", line.site(), line.text.trim()))
            .collect();
        assert!(
            elsewhere.is_empty(),
            "ask {instead} in {ITS_PLACE}:\n{}",
            elsewhere.join("\n")
        );
        assert_eq!(sites.len(), 1, "{ITS_PLACE} asks once: {sites:?}");
    }
}
