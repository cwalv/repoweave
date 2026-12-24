//! Every pause point `src/` declares has a row in the kill matrix's table, and
//! every row a point. A row says which kills reach its point, or why none does.

use crate::common::src_scan;
use std::collections::BTreeSet;

const TABLE: &str = "tests/kill_matrix/kill_matrix_test.rs";

fn rows() -> BTreeSet<String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(TABLE);
    let text = std::fs::read_to_string(path).unwrap();
    let point = |line: &str| {
        let named = line.trim().strip_prefix("point: \"")?;
        named.strip_suffix("\",").map(str::to_owned)
    };
    text.lines().filter_map(point).collect()
}

#[test]
fn every_pause_point_has_a_row_and_every_row_a_point() {
    let (declared, listed) = (src_scan::pause_points(), rows());
    assert!(declared.len() > 20, "{declared:?}");
    let missing: Vec<_> = declared.difference(&listed).collect();
    let gone: Vec<_> = listed.difference(&declared).collect();
    assert!(
        missing.is_empty() && gone.is_empty(),
        "declared in src and without a row in {TABLE}: {missing:?}; a row without a point: {gone:?}"
    );
}
