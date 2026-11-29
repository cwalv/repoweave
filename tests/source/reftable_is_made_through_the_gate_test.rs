//! A test that makes a repository on the reftable ref storage runs it only on
//! a git that can: reftable arrived in git 2.45, and the git floor is older.
//!
//! A file under `src/` or `tests/` that spells `--ref-format` or the word
//! `reftable` as a format to initialize with must also name one of the gates
//! that skips the storage on an older git, so a loop over the formats cannot
//! run `git init --ref-format=reftable` on a git that does not know it.
//! `src/git.rs` holds the one gate for unit tests and
//! `tests/sync/land_drift_test.rs` the probe for the integration tests.

use std::path::{Path, PathBuf};

const GATES: &[&str] = &["ref_storages(", "makes_reftable("];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read dir").flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// The files in `sources` that make a repository on a named ref format with no
/// gate in the same file. `(path, text)` pairs, so a test can plant one.
fn ungated(sources: &[(String, String)]) -> Vec<String> {
    sources
        .iter()
        .filter(|(path, text)| {
            let makes_one = text.contains("--ref-format");
            let gated = GATES.iter().any(|gate| text.contains(gate));
            makes_one && !gated && !path.ends_with("reftable_is_made_through_the_gate_test.rs")
        })
        .map(|(path, _)| path.clone())
        .collect()
}

fn read_tree() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for dir in ["src", "tests"] {
        rust_files(&root.join(dir), &mut files);
    }
    files
        .into_iter()
        .map(|file| {
            let text = std::fs::read_to_string(&file).expect("read source");
            (
                file.strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
                text,
            )
        })
        .collect()
}

#[test]
fn every_file_that_makes_a_repository_on_a_named_ref_format_names_its_gate() {
    let tree = read_tree();
    let makers = tree
        .iter()
        .filter(|(_, text)| text.contains("--ref-format"))
        .count();
    assert!(
        makers >= 3,
        "{makers} file(s) name `--ref-format`; too few means the needle stopped matching"
    );
    let strays = ungated(&tree);
    assert!(
        strays.is_empty(),
        "these files initialize a repository on a named ref format with no gate \
         (`ref_storages()` in unit tests, `makes_reftable()` in integration tests): {strays:?}"
    );
}

#[test]
fn a_loop_over_the_formats_with_no_gate_is_what_this_reports() {
    let planted = [(
        "src/planted.rs".to_owned(),
        "for format in [\"files\", \"reftable\"] { git(&[\"init\", &format!(\"--ref-format={format}\")]) }"
            .to_owned(),
    )];
    assert_eq!(ungated(&planted), ["src/planted.rs"]);
    let gated = [(
        "src/planted.rs".to_owned(),
        "for init in ref_storages() { git(&init) } // --ref-format".to_owned(),
    )];
    assert!(ungated(&gated).is_empty());
}
