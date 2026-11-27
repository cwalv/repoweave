//! Structural pins over who writes a re-pin record.
//!
//! Licensed as prohibitions over an enumerable population: the call sites of
//! the seam's commit operations, and of the shared report of a pin moved
//! backward by name. Both read the production lines of every file under
//! `src/` (comment lines and `#[cfg(test)]` items dropped), so a site in a
//! trailing comment or a block comment is read as a use; nothing outside
//! `src/` is read.

use crate::common;

use common::src_scan::{production_lines, SourceLine};
use std::collections::BTreeSet;

fn in_seam(file: &str) -> bool {
    file == "git.rs" || file.starts_with("git/") || file == "vcs.rs" || file.starts_with("vcs/")
}

fn sites(needle: &str) -> Vec<SourceLine> {
    production_lines()
        .into_iter()
        .filter(|line| line.text.contains(needle))
        .collect()
}

/// A commit outside the record writers could carry a lock change with no
/// record of the members its verb named: every commit the seam makes for a
/// caller goes through `src/repin.rs`, and the conclusion of a result core
/// composed through `src/take_in.rs`, whose callers take their notes from it.
/// A written commit that holds no lock is outside the rule: the records
/// branch's own commits, and a member's merge into a branch no checkout
/// holds.
#[test]
fn every_commit_of_a_staged_change_goes_through_the_record_writer() {
    for (needle, writer, holding_no_lock) in [
        (".commit_only(", "repin.rs", &[][..]),
        (
            ".write_commit(",
            "repin.rs",
            &[("records.rs", 3), ("project_merge.rs", 1)][..],
        ),
        ("CommitWhat::Composed", "take_in.rs", &[][..]),
    ] {
        let found = sites(needle);
        assert!(
            found.iter().any(|line| line.file == writer),
            "the scan no longer sees src/{writer} use {needle}"
        );
        let outside: Vec<String> = found
            .iter()
            .filter(|line| line.file != writer && !in_seam(&line.file))
            .filter(|line| !holding_no_lock.iter().any(|(file, _)| line.file == *file))
            .map(SourceLine::site)
            .collect();
        for (file, count) in holding_no_lock {
            let at = found.iter().filter(|line| line.file == *file).count();
            assert_eq!(
                at, *count,
                "{needle} in src/{file}: audit each site that holds no lock"
            );
        }
        assert!(
            outside.is_empty(),
            "{needle} used outside src/{writer}: {outside:?}"
        );
    }
}

/// A verb that reports a pin moved backward by name moved it by name, so
/// its lock commit names the members it moved: every file calling the report
/// also builds a by-name commit.
#[test]
fn every_file_reporting_a_backward_re_pin_by_name_commits_it_by_name() {
    let reporting: BTreeSet<String> = sites("report_backward_repin(")
        .into_iter()
        .filter(|line| !line.text.contains("fn report_backward_repin("))
        .map(|line| line.file)
        .collect();
    assert!(
        reporting.contains("member_pin.rs"),
        "the scan no longer sees member pin's report: {reporting:?}"
    );
    let naming: BTreeSet<String> = sites("by_name(")
        .into_iter()
        .map(|line| line.file)
        .collect();
    let unnamed: Vec<&String> = reporting.difference(&naming).collect();
    assert!(
        unnamed.is_empty(),
        "these report a backward re-pin by name but commit nothing by name: {unnamed:?}"
    );
}
