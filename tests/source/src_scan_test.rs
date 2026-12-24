//! What `common::src_scan` hands a source rule, over a planted `src/`: a rule is
//! blind to a violation the scan leaves out, so the scan leaves out only what
//! the module tree compiles for the tests alone.

use crate::common::{self, src_scan};
use src_scan::{production_lines_in, test_region_lines_in, SourceLine};
use std::collections::BTreeSet;

const VIOLATION: &str = "fn f() { forbidden(); }";

const FILES: &[(&str, &[&str])] = &[
    (
        "lib.rs",
        &[
            "mod plain;",
            "#[cfg(test)]",
            "mod gated;",
            "#[cfg(all(test, feature = \"x\"))]",
            "mod gated_with_more;",
            "#[cfg(any(test, feature = \"x\"))]",
            "mod in_a_feature_too;",
            "mod engine_tests;",
            "mod both;",
            "#[cfg(test)]",
            "mod both_again;",
        ],
    ),
    (
        "plain.rs",
        &[
            "#[cfg(test)]",
            "#[path = \"both.rs\"]",
            "mod once_more;",
            "#[cfg(test)]",
            "mod tests;",
            "mod deeper;",
        ],
    ),
    ("plain/tests.rs", &[]),
    ("plain/deeper.rs", &[]),
    ("gated.rs", &["mod helper;"]),
    ("gated/helper.rs", &[]),
    ("gated_with_more/mod.rs", &[]),
    ("in_a_feature_too.rs", &[]),
    ("engine_tests.rs", &[]),
    ("both.rs", &[]),
    (
        "both_again.rs",
        &["#[path = \"plain/deeper.rs\"]", "mod deeper;"],
    ),
    ("bin/tool.rs", &[]),
];

const FOR_TESTS_ONLY: [&str; 5] = [
    "both_again.rs",
    "gated.rs",
    "gated/helper.rs",
    "gated_with_more/mod.rs",
    "plain/tests.rs",
];

fn violating(lines: &[SourceLine]) -> BTreeSet<&str> {
    let found = lines.iter().filter(|line| line.text.contains("forbidden("));
    found.map(|line| line.file.as_str()).collect()
}

#[test]
fn a_violation_is_left_out_only_where_the_tests_alone_compile_it() {
    let src = common::tempdir().unwrap();
    for (file, declares) in FILES {
        let at = src.path().join(file);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, [declares, &[VIOLATION][..]].concat().join("\n")).unwrap();
    }
    let for_tests = BTreeSet::from(FOR_TESTS_ONLY);
    let all: BTreeSet<&str> = FILES.iter().map(|(file, _)| *file).collect();

    let production = production_lines_in(src.path());
    assert_eq!(violating(&production), &all - &for_tests);
    let tests = test_region_lines_in(src.path());
    assert_eq!(violating(&tests), for_tests);
}
