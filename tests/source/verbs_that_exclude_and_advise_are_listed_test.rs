//! Which verbs hold the op lease, and which only decline beside a running
//! operation, is listed here. `docs/internals/concurrency.md` puts universal
//! per-verb mutual exclusion out of scope on purpose; what is here fails where
//! a verb crosses that line, so that crossing it is a decision.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The sites outside `op_state.rs` that acquire the op lease: the take-in
/// operations' one acquisition, `pull`'s and `update --remote`'s, and
/// `adopt`'s, an operation that moves stores between two weaves and stops
/// and resumes as the others do.
///
/// `op_state.rs` is the lease's own implementation, so its internal uses are
/// not the question; the question is which VERBS take it.
const LEASE_ACQUIRING_SITES: [(&str, usize); 3] =
    [("adopt.rs", 1), ("merge_upstream.rs", 1), ("sync.rs", 1)];

fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read src dir").flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Source lines with comment lines dropped, so prose naming a call is not
/// counted as one.
fn code_lines(text: &str) -> Vec<&str> {
    text.lines()
        .map(str::trim_start)
        .filter(|line| !line.starts_with("//"))
        .collect()
}

/// Call sites of `needle` per file under `src/`, excluding `op_state.rs`.
fn call_sites(needle: &str) -> Vec<(String, usize)> {
    let src = src_dir();
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    files.sort();

    let mut found = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&src)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if rel == "op_state.rs" {
            continue;
        }
        let text = std::fs::read_to_string(&file).expect("read source file");
        let count = code_lines(&text)
            .iter()
            .filter(|line| line.contains(needle))
            .count();
        if count > 0 {
            found.push((rel, count));
        }
    }
    found
}

/// **Boundary: rwv does not serialize its verbs against each other.** The op
/// lease is `sync`'s tool. Git does not serialize its commands either, and a
/// lease across the whole verb surface would install the wedged-workspace
/// failure mode everywhere — a stale claim needs a human, which is a cost worth
/// paying once, at the one place a half-applied multi-repo operation would
/// otherwise corrupt.
///
/// STRUCTURAL PIN, licensed as a prohibition over an enumerable population:
/// "no verb acquires" is a claim about source, and the behavioral form —
/// driving every verb concurrently against every other — is a product of the
/// verb surface with itself.
///
/// SCOPE, and therefore what is invisible here: this reads `acquire_op(` on
/// non-comment lines of `src/**/*.rs`, excluding `op_state.rs` itself. A verb
/// that reached exclusion by some other route — its own `create_new` on a file
/// of its own, an `flock`, a lease taken through a helper this does not name —
/// is not caught. What narrows that gap is not here but in
/// `tests/source/state_file_publish_audit_test.rs`, which holds `StateFile::ALL` —
/// the closed, derived set of names rwv keeps as state, the claim files among
/// them — to its declared constants in both directions. A new exclusion
/// mechanism has to add a `StateFile` to get a `StatePath` at all, and that
/// file reddens when a constant for one appears without it.
#[test]
fn the_op_lease_is_syncs_tool_and_not_a_verb_surface_mutex() {
    let sites = call_sites("acquire_op(");

    assert!(
        !sites.is_empty(),
        "non-vacuity: the scan must find the acquisition it exists to bound. \
         An empty result means the spelling moved and this pin is measuring \
         nothing."
    );

    let expected: BTreeSet<(String, usize)> = LEASE_ACQUIRING_SITES
        .iter()
        .map(|&(file, count)| (file.to_string(), count))
        .collect();
    let actual: BTreeSet<(String, usize)> = sites.iter().cloned().collect();

    assert_eq!(
        actual, expected,
        "the op lease is acquired outside `sync` (or has moved). Extending \
         exclusive leases across the verb surface is out of scope by ruling, \
         not by omission: read docs/internals/concurrency.md before widening \
         this list, and if the ruling has changed, change it there first."
    );
}

/// Every module that takes the advisory check, so a docstring never has to
/// carry the list: dispatch's table, which every verb passes; the verb that
/// names another workweave than the one it runs in; and `leave`, which asks in
/// every workspace that has a checkout of what it leaves. `leave` holds each
/// repository's store while it works and records no operation, since there is
/// nothing of it to continue or abort.
const ADVISORY_REFUSAL_SITES: [(&str, usize); 3] = [
    ("cli/during_op.rs", 1),
    ("leave.rs", 1),
    ("workweave.rs", 1),
];

/// **Which verbs advise and which exclude is enumerated HERE, where adding one
/// reddens the enumeration.**
///
/// This exists because the prose form kept rotting. Three times while this
/// machinery was being built, a sentence describing it went false while every
/// test stayed green:
/// a docstring claiming the index's verbs were gated by the lease when they
/// reach this read instead; its replacement listing four callers, which a
/// sibling change made five; and an audit's message saying "both entries" of a
/// set that had grown to four. Each was a correct mechanism with prose that
/// enumerated, and prose cannot redden.
///
/// So the division of labor is: a docstring states the INVARIANT — this call
/// advises, `acquire_op` excludes — and this pin owns the MEMBERSHIP. A new
/// caller of either lands here as a failure with the file named, which is the
/// moment to ask which side of the boundary it belongs on.
///
/// SCOPE: `check_no_op_in_progress(` on non-comment lines of `src/**/*.rs`,
/// excluding `op_state.rs`. A caller reaching the check through a wrapper this
/// does not name is invisible, exactly as for the acquisition census above.
#[test]
fn the_advisory_checks_callers_are_enumerated_where_a_new_one_reddens_it() {
    let sites = call_sites("check_no_op_in_progress(");

    assert!(
        !sites.is_empty(),
        "non-vacuity: an empty scan means the spelling moved and this pin is \
         measuring nothing."
    );

    let expected: BTreeSet<(String, usize)> = ADVISORY_REFUSAL_SITES
        .iter()
        .map(|&(file, count)| (file.to_string(), count))
        .collect();
    let actual: BTreeSet<(String, usize)> = sites.iter().cloned().collect();

    assert_eq!(
        actual, expected,
        "the set of verbs taking the advisory refusal changed. That is not \
         forbidden — it is the decision this pin exists to surface: a verb that \
         declines to start while an op is in flight belongs here, and one that \
         needs the operation excluded belongs on `acquire_op`, which is a \
         different act with a different cost. Update this list in the same \
         change, and check that no docstring has re-acquired a copy of it."
    );
}
