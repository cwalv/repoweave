//! What rwv wrote down of its own writes is read where whose a thing is gets
//! decided, and nowhere else: a verb that reads it beside that decides a second
//! time, by a rule of its own.

use crate::common;

use common::src_scan::production_lines;

#[test]
fn what_rwv_last_wrote_is_read_only_where_whose_a_thing_is_gets_decided() {
    let lines = production_lines();
    let reads = |text: &str| {
        text.match_indices("own_texts(")
            .any(|(at, _)| !text[..at].ends_with("edit_"))
    };
    let reading = lines.iter().filter(|line| reads(&line.text));
    let (inside, outside): (Vec<_>, Vec<_>) = reading
        .map(|line| line.site())
        .partition(|site| site.contains("whose/") || site.contains("owned_state.rs"));
    assert!(!inside.is_empty(), "the scan no longer sees judge's reader");
    assert!(
        outside.is_empty(),
        "these ask rwv's notes and not `judge`: {outside:?}"
    );
}
