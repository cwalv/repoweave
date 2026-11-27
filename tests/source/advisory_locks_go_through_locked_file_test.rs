//! Every advisory lock rwv takes on a file is taken through `liveness::LockedFile`.
//!
//! The type lets the lock go on the open description before the file closes, so
//! a copy of the description a child holds between its fork and its exec keeps
//! no lock. A lock taken on a bare `File` with the standard library's or the
//! platform's own call has no such drop and leaves a held lock in every child
//! that inherits the descriptor.
//!
//! The rule is held by scanning production source for the calls that take or
//! release a lock on a file: only `liveness.rs`, which defines the type, may
//! hold one. `vcs/testing.rs` is the one other file that spells `try_lock`, on
//! a `std::sync::Mutex` of a test double, and is allowed that needle alone.
//!
//! Residue: a blocking `File::lock()` and `File::lock_shared()` spell as
//! `.lock()`, which is also `Mutex::lock`, so only the shared form and the
//! try-forms are matched by name; a blocking exclusive lock written that way
//! is not seen. No production line takes one.

use crate::common::src_scan::{production_lines, SourceLine};

const OWNER: &str = "liveness.rs";

const LOCK_CALLS: &[&str] = &[
    "try_lock_shared",
    ".lock_shared(",
    ".try_lock(",
    ".unlock()",
    "LockFileEx",
    "UnlockFileEx",
    "flock(",
    "F_SETLK",
    "F_SETLKW",
];

/// Files that spell a needle for something that is not a file lock.
const NOT_FILE_LOCKS: &[(&str, &str)] = &[("vcs/testing.rs", ".try_lock(")];

fn strays(lines: &[SourceLine]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| line.file != OWNER)
        .flat_map(|line| {
            LOCK_CALLS
                .iter()
                .filter(|needle| line.text.contains(**needle))
                .filter(|needle| !NOT_FILE_LOCKS.contains(&(line.file.as_str(), **needle)))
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
        owned >= 3,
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
        planted("sync.rs", "    file.try_lock_shared().unwrap();"),
        planted("sync.rs", "    file.unlock().unwrap();"),
        planted("vcs/testing.rs", "    self.log.try_lock().is_ok()"),
        planted("liveness.rs", "    file.unlock()"),
    ]);
    assert_eq!(reported.len(), 2, "{reported:?}");
    assert!(reported.iter().all(|line| line.starts_with("sync.rs:1")));
}
