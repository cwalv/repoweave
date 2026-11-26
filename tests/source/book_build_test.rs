//! `scripts/build-book.sh` builds the published book with the pinned mdbook
//! pair and fails on anything mdbook logs above INFO, which mdbook itself
//! exits 0 over. CI's book job runs it, so a release cannot carry a book that
//! does not build cleanly.
//!
//! The builds need mdbook and mdbook-mermaid on PATH, at the pinned versions,
//! and are skipped where they are absent; the CI job is where they always
//! run.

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

fn tools_present() -> bool {
    !common::skip_without_tool("mdbook") && !common::skip_without_tool("mdbook-mermaid")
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
fn the_published_book_builds_with_no_warning() {
    if !tools_present() {
        return;
    }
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
fn a_book_whose_build_logs_an_error_fails() {
    if !tools_present() {
        return;
    }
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

/// CI builds the book with the script, after installing the script's pinned
/// pair, and the site publishes with the same pair.
#[test]
fn ci_builds_the_book_with_the_pair_the_site_publishes_with() {
    let ci = std::fs::read_to_string(root().join(".github/workflows/ci-checks.yml")).unwrap();
    assert!(ci.contains("run: scripts/build-book.sh --install"), "{ci}");
    assert!(ci.contains("run: scripts/build-book.sh\n"), "{ci}");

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
