//! Each `config-rejected` finding's printed setter, run as printed, clears it.

use std::path::{Path, PathBuf};

use crate::common;

fn weave() -> (tempfile::TempDir, PathBuf) {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    common::cli::succeed(&["init", "demo", "--history", "linear"], &ws);
    (tmp, ws)
}

fn origin_with(bare: &Path, files: &[(&str, &str)]) -> String {
    let parent = bare.parent().unwrap();
    std::fs::create_dir_all(parent).unwrap();
    common::git_in(
        parent,
        &[
            "init",
            "--bare",
            "--initial-branch=main",
            bare.to_str().unwrap(),
        ],
    );
    let seed = parent.join("seed");
    common::git_in(
        parent,
        &["clone", bare.to_str().unwrap(), seed.to_str().unwrap()],
    );
    common::git_in(&seed, &["config", "user.email", "test@test.com"]);
    common::git_in(&seed, &["config", "user.name", "Test"]);
    for (path, content) in files {
        let file = common::under(&seed, path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }
    common::git_in(&seed, &["add", "."]);
    common::git_in(&seed, &["commit", "-m", "initial"]);
    common::git_in(&seed, &["push", "origin", "main"]);
    common::file_url(bare)
}

fn doctor(ws: &Path) -> String {
    common::cli::describe(&common::cli::run(&["doctor"], ws))
}

/// The arguments of `line`, split as a shell splits them, single quotes
/// holding a word together.
fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut started = false;
    for c in line.chars() {
        match c {
            '\'' => {
                quoted = !quoted;
                started = true;
            }
            ' ' if !quoted => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

/// Runs, from `ws`, the command `text` prints beginning `prefix`: quoted in
/// backticks, or alone on its line.
fn run_printed(text: &str, prefix: &str, ws: &Path) -> String {
    let at = text
        .find(&format!("`{prefix}"))
        .map(|i| i + 1)
        .or_else(|| text.find(prefix))
        .unwrap_or_else(|| panic!("no `{prefix}` printed: {text}"));
    let rest = &text[at..];
    let end = rest.find(|c| c == '`' || c == '\n').unwrap_or(rest.len());
    let line = &rest[..end];
    let args = words(&line["rwv ".len()..]);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    common::cli::describe(&common::cli::succeed(&args, ws))
}

fn member_dir(ws: &Path) -> PathBuf {
    let manifest =
        repoweave::manifest::Manifest::from_path(&ws.join("projects/demo/rwv.toml")).unwrap();
    let (path, _) = manifest.iter_entries().next().unwrap();
    ws.join(path.as_str())
}

#[test]
fn a_member_that_comes_to_declare_its_own_workspace_is_opted_out_by_the_printed_setter() {
    let (tmp, ws) = weave();
    let url = origin_with(
        &tmp.path().join("origin/acme/crate.git"),
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"crate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            ("src/lib.rs", ""),
        ],
    );
    common::cli::succeed(&["member", "add", &url], &ws);
    let member = member_dir(&ws);
    let manifest = member.join("Cargo.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, format!("{text}\n[workspace]\nmembers = []\n")).unwrap();
    common::git_in(&member, &["commit", "-qam", "its own workspace"]);

    let found = doctor(&ws);
    assert!(
        found.contains("config-rejected") && found.contains("declares its own [workspace]"),
        "{found}"
    );
    run_printed(&found, "rwv integration set cargo-workspace exclude ", &ws);

    let after = doctor(&ws);
    assert!(!after.contains("config-rejected"), "{after}");
}

#[test]
fn a_declared_static_file_not_there_is_dropped_by_the_printed_setter_keeping_the_rest() {
    let (_tmp, ws) = weave();
    let project = ws.join("projects/demo");
    std::fs::write(project.join("KEEP.md"), "kept\n").unwrap();
    common::git_in(&project, &["add", "KEEP.md"]);
    common::git_in(&project, &["commit", "-qm", "a file to surface"]);
    common::cli::succeed(&["integration", "set-enabled", "static-files", "true"], &ws);
    common::cli::run(
        &[
            "integration",
            "set",
            "static-files",
            "files",
            "[\"KEEP.md\", \"GONE.md\"]",
        ],
        &ws,
    );

    let found = doctor(&ws);
    assert!(
        found.contains("config-rejected") && found.contains("'GONE.md' not found"),
        "{found}"
    );
    assert!(
        found.contains("`rwv integration set static-files files '[\"KEEP.md\"]'`"),
        "{found}"
    );
    run_printed(&found, "rwv integration set static-files files ", &ws);

    let after = doctor(&ws);
    assert!(!after.contains("config-rejected"), "{after}");
    assert!(ws.join("KEEP.md").exists(), "the kept entry still surfaces");
}

/// A name both lists claim. No verb writes it, since each setter refuses the
/// second claim; a hand edit of `rwv.toml` does, and the setter `drops`
/// names, run as printed, recovers it.
fn a_name_both_lists_claim_is_dropped_by_the_printed_setter(drops: &str) {
    let (_tmp, ws) = weave();
    let project = ws.join("projects/demo");
    std::fs::write(project.join("SHARED.md"), "shared\n").unwrap();
    std::fs::write(project.join("OTHER.md"), "other\n").unwrap();
    common::git_in(&project, &["add", "SHARED.md", "OTHER.md"]);
    common::git_in(&project, &["commit", "-qm", "files"]);
    common::cli::succeed(&["integration", "set-enabled", "static-files", "true"], &ws);
    common::cli::succeed(
        &[
            "integration",
            "set",
            "static-files",
            "files",
            "[\"OTHER.md\", \"SHARED.md\"]",
        ],
        &ws,
    );
    let manifest = project.join("rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(
        &manifest,
        format!("[workweave]\nlink = [\"SHARED.md\", \"node_modules\"]\n\n{text}"),
    )
    .unwrap();

    let found = doctor(&ws);
    assert!(
        found.contains("config-rejected") && found.contains("declared in both"),
        "{found}"
    );
    run_printed(&found, drops, &ws);

    let after = doctor(&ws);
    assert!(!after.contains("config-rejected"), "{after}");
}

#[test]
fn a_name_both_lists_claim_is_dropped_from_static_files_by_the_printed_setter() {
    a_name_both_lists_claim_is_dropped_by_the_printed_setter(
        "rwv integration set static-files files '[\"OTHER.md\"]'",
    );
}

#[test]
fn a_name_both_lists_claim_is_dropped_from_the_link_list_by_the_printed_setter() {
    a_name_both_lists_claim_is_dropped_by_the_printed_setter("rwv workweave set-link node_modules");
}
