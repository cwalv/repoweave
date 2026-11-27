//! `scripts/build-book.sh` builds the published book with the pinned mdbook
//! pair and fails on anything mdbook logs above INFO, which mdbook itself
//! exits 0 over. CI's book job runs it, so a release cannot carry a book that
//! does not build cleanly.
//!
//! The builds need mdbook and mdbook-mermaid on PATH, at the pinned versions,
//! so the suite leaves them ignored and `scripts/ci-local.sh --stages=book`
//! runs them, as the release tier and CI's book job do. Run there, a missing
//! tool fails them.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::common;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn build_book(book: &Path) -> std::process::Output {
    Command::new("sh")
        .arg(root().join("scripts/build-book.sh"))
        .arg(book)
        .output()
        .unwrap()
}

fn require_the_tools() {
    for tool in ["mdbook", "mdbook-mermaid"] {
        assert!(
            which::which(tool).is_ok(),
            "{tool} is not on PATH; `scripts/build-book.sh --install` installs the pinned pair"
        );
    }
}

/// The pin the script installs and builds with.
fn script_pin(name: &str) -> String {
    let script = std::fs::read_to_string(root().join("scripts/build-book.sh")).unwrap();
    let prefix = format!("{name}=\"");
    script
        .lines()
        .find_map(|line| line.strip_prefix(&prefix)?.strip_suffix('"'))
        .unwrap_or_else(|| panic!("build-book.sh sets {name}"))
        .to_owned()
}

#[test]
#[ignore = "needs mdbook: scripts/ci-local.sh --stages=book runs it"]
fn the_published_book_builds_with_no_warning() {
    require_the_tools();
    let out = build_book(&root());
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// mdbook logs an include it cannot read as an error and still exits 0;
/// the script is what turns that into a failed build.
#[test]
#[ignore = "needs mdbook: scripts/ci-local.sh --stages=book runs it"]
fn a_book_whose_build_logs_an_error_fails() {
    require_the_tools();
    let tmp = common::tempdir().unwrap();
    let book = tmp.path().join("book");
    std::fs::create_dir_all(book.join("docs")).unwrap();
    std::fs::copy(root().join("book.toml"), book.join("book.toml")).unwrap();
    std::fs::write(
        book.join("docs/SUMMARY.md"),
        "# Summary\n\n- [Intro](intro.md)\n",
    )
    .unwrap();
    std::fs::write(
        book.join("docs/intro.md"),
        "# Intro\n\n{{#include does-not-exist.md}}\n",
    )
    .unwrap();

    let out = build_book(&book);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("does-not-exist.md"), "{stderr}");
}

/// CI runs the book stage after installing the script's pinned pair, and the
/// site publishes with the same pair.
#[test]
fn ci_runs_the_book_stage_with_the_pair_the_site_publishes_with() {
    let ci = std::fs::read_to_string(root().join(".github/workflows/ci-checks.yml")).unwrap();
    assert!(ci.contains("run: scripts/build-book.sh --install"), "{ci}");
    assert!(
        ci.contains("run: scripts/ci-local.sh --stages=book\n"),
        "{ci}"
    );

    let pages = std::fs::read_to_string(root().join(".github/workflows/pages.yml")).unwrap();
    assert!(
        pages.contains(&format!(
            "mdbook-version: \"{}\"",
            script_pin("MDBOOK_VERSION")
        )),
        "{pages}"
    );
    assert!(
        pages.contains(&format!(
            "tool: mdbook-mermaid@{}",
            script_pin("MERMAID_VERSION")
        )),
        "{pages}"
    );
}
