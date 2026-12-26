//! The `rwv` an integration test runs carries the test pause exactly when the
//! cargo invocation that built it enabled `test-pause`, and the build every
//! release makes carries none.
//!
//! The suite's own stages pass the feature, so there the first test pins that
//! the binary every harness spawns is the paused build, and that the scan can
//! see a test variable at all. scripts/ci-local.sh's no-test-pause stage
//! builds this file with no feature flags, as releases build, and runs both:
//! the second asserts no pause survived whatever the feature defaults are,
//! which the first, comparing against this build's own features, cannot.
//!
//! The marker is the prefix every variable the feature reads begins with,
//! `RWV_TEST_`: the only code in the binary that spells one is the code that
//! reads it, so a build holding none of those bytes holds no read of any of
//! them, whichever is added next. The comparison of a removal with `judge` is
//! looked for by words of its own as well.

use crate::common;

use common::pause::ARMING_VARIABLE;

const TEST_VARIABLE_PREFIX: &str = "RWV_TEST_";

const ONLY_THE_COMPARISON_SAYS: &str = "goes without a line";

fn spawned_rwv_spells(marker: &str) -> bool {
    let spawned = assert_cmd::cargo::cargo_bin("rwv");
    let canonical = |path: &std::path::Path| {
        repoweave::path_spelling::resolve(path)
            .unwrap_or_else(|e| panic!("cannot resolve {}: {e}", path.display()))
    };
    assert_eq!(
        canonical(&spawned),
        canonical(std::path::Path::new(env!("CARGO_BIN_EXE_rwv"))),
        "the binary tests spawn is not the one cargo built for this test target"
    );
    let bytes = std::fs::read(&spawned)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", spawned.display()));
    let marker = marker.as_bytes();
    bytes.windows(marker.len()).any(|window| window == marker)
}

#[test]
fn the_rwv_an_integration_test_runs_carries_the_pause_exactly_when_built_with_the_feature() {
    let featured = cfg!(feature = "test-pause");
    assert!(ARMING_VARIABLE.starts_with(TEST_VARIABLE_PREFIX));
    for marker in [TEST_VARIABLE_PREFIX, ONLY_THE_COMPARISON_SAYS] {
        assert_eq!(
            spawned_rwv_spells(marker),
            featured,
            "built {} the test-pause feature, the spawned rwv {} \"{marker}\"",
            if featured { "with" } else { "without" },
            if featured { "lacks" } else { "carries" },
        );
    }
}

#[test]
#[ignore = "scripts/ci-local.sh's no-test-pause stage runs it, in the build releases make"]
fn the_build_releases_make_carries_no_pause() {
    assert!(
        !spawned_rwv_spells(TEST_VARIABLE_PREFIX),
        "the rwv built with no feature flags spells a test variable: a release would read one"
    );
    assert!(!spawned_rwv_spells(ONLY_THE_COMPARISON_SAYS));
}
