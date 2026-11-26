//! `rwv explain <verb>` names a verb's JSON Schema by its URL; `--schema`
//! prints it in full.

use std::path::{Path, PathBuf};

use crate::common;
use repoweave::explain::{embedded_schema, embedded_schema_names, known_verbs};

fn explain(args: &[&str]) -> std::process::Output {
    common::rwv().arg("explain").args(args).output().unwrap()
}

fn stdout(out: &std::process::Output) -> String {
    assert!(out.status.success(), "{}", common::cli::describe(out));
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

fn schemas_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/reference/schemas")
}

fn schema_lines(page: &str) -> Vec<&str> {
    page.lines()
        .filter(|line| line.contains("/docs/reference/schemas/") && line.contains("--schema"))
        .collect()
}

fn fenced_json_blocks(page: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut open: Option<String> = None;
    for line in page.lines() {
        match (&mut open, line) {
            (None, "```json") => open = Some(String::new()),
            (Some(body), "```") => {
                blocks.push(std::mem::take(body));
                open = None;
            }
            (Some(body), _) => {
                body.push_str(line);
                body.push('\n');
            }
            (None, _) => {}
        }
    }
    blocks
}

/// A bundle that inlines its schema costs an agent that wants one flag the
/// whole schema (`doctor` was 129 KB). Catches the default bundle carrying a
/// fenced JSON block, or a schema line that does not name the flag.
#[test]
fn a_default_bundle_holds_no_inlined_schema_and_names_the_flag_that_prints_it() {
    let mut with_schema = 0;
    for verb in known_verbs() {
        let page = stdout(&explain(&[verb]));
        assert!(
            fenced_json_blocks(&page).is_empty(),
            "`rwv explain {verb}` inlines a schema"
        );
        for line in schema_lines(&page) {
            with_schema += 1;
            assert!(
                line.contains("rwv explain ") && line.contains(" --schema"),
                "{verb}: {line}"
            );
        }
    }
    assert!(
        with_schema >= 15,
        "{with_schema} schema lines across the verbs"
    );
}

/// The URL a bundle gives is what `--json` output carries as `$schema`, so an
/// agent that reads either finds the same file. Catches a bundle naming a
/// schema URL that no output carries.
#[test]
fn the_bundles_schema_url_is_the_one_json_output_carries() {
    let w = common::build_workspace("p", &[("github/o/owned", "owned")]);
    let out = common::rwv()
        .args(["status", "--json"])
        .current_dir(&w.workspace)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let carried = doc["$schema"]
        .as_str()
        .expect("status --json carries $schema");

    let page = stdout(&explain(&["status"]));
    let line = *schema_lines(&page)
        .first()
        .expect("status names its schema");
    assert_eq!(line.split_whitespace().next(), Some(carried), "{line}");
}

/// The spelling the bundle prints is run as printed, and the schema it yields
/// is the published schema file. Catches a flag that prints nothing, a
/// different schema, or the schema left as a URL.
#[test]
fn the_printed_spelling_inlines_the_published_schema() {
    for verb in ["doctor", "land", "status"] {
        let page = stdout(&explain(&[verb]));
        let line = *schema_lines(&page)
            .first()
            .expect("the bundle names its schema");
        let command = common::advised_command(line, "rwv explain");
        let inlined = common::run_advised(&command, std::env::temp_dir());
        let inlined = stdout(&inlined);
        let blocks = fenced_json_blocks(&inlined);
        assert_eq!(blocks.len(), 1, "{verb}: {command}");
        let printed: serde_json::Value = serde_json::from_str(&blocks[0]).unwrap();
        let published: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(schemas_dir().join(format!("{verb}.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(printed, published, "{verb}");
        assert!(
            schema_lines(&inlined).is_empty(),
            "{verb}: the URL line stays"
        );
    }
}

/// A page that shares one verb's bundle with a second schema prints both.
/// Catches `--schema` replacing only the first schema line.
#[test]
fn a_bundle_naming_two_schemas_prints_both() {
    let page = stdout(&explain(&["update"]));
    assert_eq!(schema_lines(&page).len(), 2, "{page}");
    let inlined = stdout(&explain(&["--schema", "update"]));
    assert_eq!(fenced_json_blocks(&inlined).len(), 2);
}

/// The default `doctor` bundle is a fraction of the one with its schema in it.
/// Catches the schema coming back into the default bundle.
#[test]
fn the_default_doctor_bundle_is_a_fraction_of_the_inlined_one() {
    let default = stdout(&explain(&["doctor"]));
    let inlined = stdout(&explain(&["doctor", "--schema"]));
    assert!(
        default.len() * 3 < inlined.len(),
        "{} vs {}",
        default.len(),
        inlined.len()
    );
}

/// `--schema` on a page that names no schema says so and exits 1, rather than
/// printing a page the reader took for the schema. Catches a silent no-op.
#[test]
fn schema_on_a_page_naming_none_refuses() {
    for args in [
        vec!["--schema"],
        vec!["prime", "--schema"],
        vec!["--schema", "no-such-token"],
    ] {
        let out = explain(&args);
        common::cli::refused(&out, repoweave::refusal::RefusalKind::NoExplainEntry);
    }
}

/// Every schema file published is one `--schema` can print. Catches a schema
/// added under `docs/reference/schemas/` and missing from the embedded set.
#[test]
fn every_published_schema_is_embedded() {
    let mut on_disk: Vec<String> = std::fs::read_dir(schemas_dir())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .map(|path| path.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    on_disk.sort();
    let mut embedded: Vec<&str> = embedded_schema_names().collect();
    embedded.sort_unstable();
    assert_eq!(on_disk, embedded);
    for name in embedded {
        assert!(embedded_schema(name).is_some());
    }
}
