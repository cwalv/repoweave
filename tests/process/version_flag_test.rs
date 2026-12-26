//! `rwv --version` leads with the Cargo version on every build. A binary built
//! inside a git checkout adds the checkout's `git describe` after it, or, with
//! `RWV_DESCRIBE=off` (this repository's own builds), that it names no commit;
//! one built from an archive has none and prints the Cargo version alone. A
//! build with the jj engine ends the note with that, and any other names none.

use crate::common;

/// The expectation is read from `CARGO_PKG_VERSION` and the build script's
/// outputs rather than from the library, so a library that returned the
/// describe string in place of the Cargo version could not agree with it.
#[test]
fn version_flag_prints_the_cargo_version_then_the_build_describe() {
    let output = common::rwv().arg("--version").output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();

    let cargo_version = env!("CARGO_PKG_VERSION");
    let note = if cfg!(rwv_describe_off) {
        Some("checkout build, no commit recorded; build with RWV_DESCRIBE=on to record it")
    } else {
        option_env!("RWV_GIT_DESCRIBE")
    };
    let expected = match (note, cfg!(feature = "jj-engine")) {
        (Some(note), true) => format!("rwv {cargo_version} ({note}, jj engine)\n"),
        (Some(note), false) => format!("rwv {cargo_version} ({note})\n"),
        (None, true) => format!("rwv {cargo_version} (jj engine)\n"),
        (None, false) => format!("rwv {cargo_version}\n"),
    };
    assert_eq!(stdout, expected);
}
