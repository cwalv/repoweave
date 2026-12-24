//! Pins the prohibitions behind rwv's symlink strategy, which prose alone
//! cannot hold.
//!
//! The strategy is full symlink parity on every platform: no junction, no copy
//! fallback, no hardlink, and a refusal rather than a warning when a link
//! cannot be made. Three of those four are prohibitions on code that does not
//! exist, and the fourth is a rule about where a decision is written. Nothing
//! about a green suite reports their violation — the defect that started this
//! was a `#[cfg(unix)]` block with no `#[cfg(windows)]` arm, which compiles
//! everywhere, passes every test on Unix, and creates no link at all on
//! Windows while reporting success.
//!
//! So the scan is the gate. What it pins:
//!
//!   - the platform symlink constructors have exactly one caller, so a new
//!     site cannot reintroduce a one-armed `cfg` block;
//!   - that caller creates a link under both `cfg`s, and picks between
//!     Windows' two constructors;
//!   - no call site hardcodes a file link, which is the shape of the bug that
//!     was live at the surfacing site;
//!   - `hard_link` stays confined to its owners, each with why a second name
//!     is safe there (see `HARDLINK_OWNERS`).
//!
//! Residue, and it is the interesting half. This reads lines, so it cannot
//! see a caller that wraps the link creation in a recovery — a
//! `.or_else(copy)` around a refused link would pass every assertion here. It
//! inherits `src_scan`'s line-leading `//` filter and its `#[cfg(test)]` skip,
//! so a needle in a block comment or a trailing comment reads as production
//! and one in an inline test module reads as absent. It says nothing about
//! `tests/`, where fixtures create links directly on purpose. And none of it
//! is runtime evidence on Windows: no test in this repository has ever run
//! there.

use crate::common;

use common::src_scan::{production_lines, SourceLine};

/// The module that owns platform link creation.
const OWNER: &str = "symlink.rs";

/// Where rwv makes a hardlink. The atomic exclusive publish links a staged
/// temp into place and removes the temp in the same call, so no second name
/// survives it. Sharing links a `reference` member's read-only tracked file
/// into another workspace, and that second name survives on purpose: it is
/// made only where the backend declares that an update replaces a file rather
/// than writing into it (tests/vcs/shared_file_conformance_test.rs proves it), so
/// neither workspace's update reaches the other's copy. A store's hold links an
/// empty lock file into place as the exclusive publish does. A write to a store
/// under way keeps a second name of each file and index it replaces, so that
/// one it does not replace is known by its identity; the write removes the
/// names when it is done.
const HARDLINK_OWNERS: &[&str] = &["durable_file.rs", "share.rs", "jj/hold.rs", "jj/pending.rs"];

/// The platform constructors, each of which is a place a link's kind is
/// decided — implicitly on Unix, explicitly on Windows.
const PLATFORM_CALLS: &[&str] = &[
    "os::unix::fs::symlink",
    "os::windows::fs::symlink_dir",
    "os::windows::fs::symlink_file",
];

fn sites<'a>(lines: &'a [SourceLine], needle: &str) -> Vec<&'a SourceLine> {
    lines.iter().filter(|l| l.text.contains(needle)).collect()
}

fn lines_of<'a>(lines: &'a [SourceLine], file: &str) -> Vec<&'a SourceLine> {
    lines.iter().filter(|l| l.file == file).collect()
}

#[test]
fn the_scan_is_pointed_at_a_whole_source_tree() {
    let lines = production_lines();
    assert!(
        lines.len() >= 10_000,
        "expected at least 10000 production lines under src/, got {} — every \
         absence asserted below would hold on an empty corpus",
        lines.len()
    );
}

#[test]
fn platform_symlink_calls_have_one_owner() {
    let lines = production_lines();
    for call in PLATFORM_CALLS {
        let found = sites(&lines, call);
        assert!(
            !found.is_empty(),
            "`{call}` was not found anywhere under src/. Each constructor has \
             to be called somewhere — a zero-site scan means the needle stopped \
             matching and this assertion is vacuous"
        );
        let strays: Vec<String> = found
            .iter()
            .filter(|l| l.file != OWNER)
            .map(|l| l.site())
            .collect();
        assert!(
            strays.is_empty(),
            "`{call}` is called outside {OWNER}: {}. A second caller is a \
             second place the directory-vs-file decision is made, and a \
             `#[cfg(unix)]`-only one creates nothing on Windows while \
             reporting success",
            strays.join(", ")
        );
    }
}

#[test]
fn the_owner_creates_a_link_on_both_platforms() {
    let lines = production_lines();
    let owner = lines_of(&lines, OWNER);
    assert!(
        !owner.is_empty(),
        "{OWNER} has no production lines — it was renamed or removed, and \
         every assertion here is then about a file that does not exist"
    );
    let has = |needle: &str| owner.iter().any(|l| l.text.contains(needle));

    assert!(
        has("#[cfg(unix)]") && has("#[cfg(windows)]"),
        "{OWNER} must define a link constructor under both cfgs. One arm \
         without the other is not a compile error: the call vanishes and the \
         caller's result stays Ok"
    );
    assert!(
        has("os::windows::fs::symlink_dir") && has("os::windows::fs::symlink_file"),
        "{OWNER} must reach both Windows constructors. Calling only one makes \
         every link of the other kind broken there, invisibly from here"
    );
}

#[test]
fn no_call_site_hardcodes_a_file_link() {
    let lines = production_lines();
    let hardcoded: Vec<String> = sites(&lines, "LinkTarget::File")
        .iter()
        .filter(|l| l.file != OWNER)
        .map(|l| l.site())
        .collect();
    assert!(
        hardcoded.is_empty(),
        "a call site names LinkTarget::File directly: {}. This is the bug that \
         was live at the surfacing site — an unconditional file link whose \
         target can be a directory (`.beads` and `.claude` are surfaced \
         directories). Classify the source with LinkTarget::on_disk, or come \
         back to docs/explanation/joints/symlinks-as-structure.md if the kind \
         really is known",
        hardcoded.join(", ")
    );
}

#[test]
fn hardlinks_are_confined_to_the_atomic_publish_and_sharing() {
    let lines = production_lines();
    let found = sites(&lines, "hard_link(");
    assert!(
        !found.is_empty(),
        "`hard_link(` was not found anywhere under src/. The atomic exclusive \
         publish uses it, so a zero-site scan means the needle stopped \
         matching and this assertion is vacuous"
    );
    let strays: Vec<String> = found
        .iter()
        .filter(|l| !HARDLINK_OWNERS.contains(&l.file.as_str()))
        .map(|l| l.site())
        .collect();
    assert!(
        strays.is_empty(),
        "hard_link is called outside {}: {}. rwv publishes owned \
         files by renaming over them, and rename replaces the directory entry \
         rather than writing through the inode — a hardlink that outlives one \
         call keeps the previous contents, silently. Hardlinks also cannot \
         name directories at all",
        HARDLINK_OWNERS.join(" and "),
        strays.join(", ")
    );
}
