//! Every advisory lock rwv takes on a file is taken through `liveness::LockedFile`.
//!
//! The type lets the lock go on the open description before the file closes, so
//! a copy of the description a child holds between its fork and its exec keeps
//! no lock. A lock taken on a bare `File` with the standard library's or the
//! platform's own call has no such drop and leaves a held lock in every child
//! that inherits the descriptor.
//!
//! Two instruments hold the rule. The standard library's `File` lock methods
//! (`lock`, `lock_shared`, `try_lock`, `try_lock_shared`, `unlock`) are
//! `disallowed-methods` in `clippy.toml`, resolved by type, so `Mutex::lock` is
//! not caught; `liveness.rs` and the test holders that stand in for another
//! process allow them by name. The platform's own calls, which `File` wraps
//! and which clippy has no `File` method to resolve, are held by a scan of
//! production source: only `liveness.rs` may spell them.

use crate::common::src_scan::{production_lines, SourceLine};

const OWNER: &str = "liveness.rs";

const LOCK_CALLS: &[&str] = &[
    "LockFileEx",
    "UnlockFileEx",
    "flock(",
    "F_SETLK",
    "F_SETLKW",
];

fn strays(lines: &[SourceLine]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| line.file != OWNER)
        .flat_map(|line| {
            LOCK_CALLS
                .iter()
                .filter(|needle| line.text.contains(**needle))
                .map(|needle| format!("{}: `{needle}` in `{}`", line.site(), line.text.trim()))
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn only_liveness_takes_or_releases_a_lock_on_a_file() {
    let lines = production_lines();
    let owned = lines
        .iter()
        .filter(|line| line.file == OWNER)
        .filter(|line| LOCK_CALLS.iter().any(|needle| line.text.contains(needle)))
        .count();
    assert!(
        owned >= 1,
        "{OWNER} holds {owned} lock call(s); too few means the needles stopped matching and \
         the stray check below would pass over an empty set"
    );
    let strays = strays(&lines);
    assert!(
        strays.is_empty(),
        "a lock on a file is taken through `liveness::LockedFile`, which lets it go before the \
         file closes so no child inherits it. Found: {strays:#?}"
    );
}

#[test]
fn a_raw_lock_outside_liveness_is_what_this_reports() {
    let planted = |file: &str, text: &str| SourceLine {
        file: file.to_owned(),
        line: 1,
        text: text.to_owned(),
    };
    let reported = strays(&[
        planted("sync.rs", "    LockFileEx(handle, flags, 0, 1, 0, &mut at)"),
        planted("sync.rs", "    libc::flock(fd, libc::LOCK_EX)"),
        planted(
            "liveness.rs",
            "    LockFileEx(handle, flags, 0, 1, 0, &mut at)",
        ),
    ]);
    assert_eq!(reported.len(), 2, "{reported:?}");
    assert!(reported.iter().all(|line| line.starts_with("sync.rs:1")));
}
