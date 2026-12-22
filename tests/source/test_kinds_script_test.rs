//! `scripts/test-kinds.sh` reads the test kinds from `.config/nextest.toml`
//! and, with `--check`, fails on a test in no kind or in two. Each test here
//! runs a copy of the script in a fixture root holding its own config and a
//! stub `cargo` that answers each `cargo nextest list` from a file: the whole
//! suite, one kind's profile, or the `-E` union of every kind's filterset.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;

const TWO_KINDS: &str = "[profile.kind-a]\n\
default-filter = 'binary(a)'\n\
\n\
[profile.kind-b]\n\
default-filter = 'binary(b)'\n";

const STUB_CARGO: &str = "#!/bin/sh\n\
printf '%s\\n' \"$*\" >> \"$PWD/calls\"\n\
listing=all\n\
prev=\n\
for arg in \"$@\"; do\n\
    [ \"$prev\" = --profile ] && listing=\"$arg\"\n\
    [ \"$arg\" = -E ] && listing=union\n\
    prev=\"$arg\"\n\
done\n\
[ -f \"$PWD/listings/$listing\" ] && cat \"$PWD/listings/$listing\"\n\
exit 0\n";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new(config: &str) -> Self {
        let dir = common::tempdir().unwrap();
        let root = dir.path();
        for sub in ["scripts", ".config", "listings", "bin"] {
            std::fs::create_dir_all(root.join(sub)).unwrap();
        }
        common::write_executable(
            &root.join("scripts/test-kinds.sh"),
            std::fs::read(repo_root().join("scripts/test-kinds.sh")).unwrap(),
        );
        std::fs::write(root.join(".config/nextest.toml"), config).unwrap();
        common::write_executable(&root.join("bin/cargo"), STUB_CARGO);
        Fixture { dir }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn listing(self, name: &str, tests: &[&str]) -> Self {
        let body: String = tests.iter().map(|t| format!("x {t}\n")).collect();
        std::fs::write(self.root().join("listings").join(name), body).unwrap();
        self
    }

    fn run(&self, args: &[&str]) -> Output {
        let path = format!(
            "{}:{}",
            self.root().join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        common::cleared_env::command(self.root().join("scripts/test-kinds.sh"))
            .args(args)
            .current_dir(self.root())
            .env("PATH", path)
            .output()
            .unwrap()
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.root().join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn stderr_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stdout_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn classified_two() -> Fixture {
    Fixture::new(TWO_KINDS)
        .listing("all", &["t1", "t2"])
        .listing("kind-a", &["t1"])
        .listing("kind-b", &["t2"])
        .listing("union", &["t1", "t2"])
}

#[test]
fn every_test_in_one_kind_passes_and_counts_each_kind() {
    let fixture = classified_two();
    let out = fixture.run(&["--check", "--release", "--features", "test-pause"]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    assert_eq!(
        stdout_of(&out),
        "test-kinds: each of 2 tests is in exactly one kind: a 1, b 1\n"
    );
    let calls = fixture.calls();
    assert_eq!(
        calls.len(),
        4,
        "the suite, each kind, and the union: {calls:?}"
    );
    for call in &calls {
        assert!(
            call.starts_with("nextest list --config-file .config/nextest.toml --run-ignored all")
                && call.ends_with(" --release --features test-pause"),
            "every listing lists the build the caller names, ignored tests included: {call}"
        );
    }
    assert!(calls.iter().any(|c| c.contains(" --profile kind-a ")));
    assert!(calls.iter().any(|c| c.contains(" --profile kind-b ")));
    assert!(
        calls
            .iter()
            .any(|c| c.contains(" -E binary(a) -E binary(b) ")),
        "{calls:?}"
    );
}

#[test]
fn a_test_in_no_kind_is_named() {
    let fixture = classified_two().listing("all", &["t1", "t2", "t3"]);
    let out = fixture.run(&["--check"]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = stderr_of(&out);
    assert!(stderr.contains("1 tests are in no kind"), "{stderr}");
    assert!(stderr.contains("  x t3\n"), "{stderr}");
    assert!(!stderr.contains("x t1"), "{stderr}");
}

#[test]
fn a_test_in_two_kinds_is_named_with_both() {
    let fixture = classified_two().listing("kind-b", &["t1", "t2"]);
    let out = fixture.run(&["--check"]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = stderr_of(&out);
    assert!(
        stderr.contains("1 tests are in more than one kind"),
        "{stderr}"
    );
    assert!(stderr.contains("  x t1 (a, b)\n"), "{stderr}");
    assert!(!stderr.contains("x t2"), "{stderr}");
}

#[test]
fn a_kind_that_selects_nothing_is_refused() {
    let fixture = classified_two().listing("kind-b", &[]);
    let out = fixture.run(&["--check"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr_of(&out).contains("kind b selects no test"),
        "{}",
        stderr_of(&out)
    );
}

#[test]
fn an_empty_suite_is_refused() {
    let fixture = classified_two().listing("all", &[]);
    let out = fixture.run(&["--check"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr_of(&out).contains("named no test"),
        "{}",
        stderr_of(&out)
    );
}

#[test]
fn filtersets_read_differently_from_nextest_are_refused() {
    let fixture = classified_two().listing("union", &["t1"]);
    let out = fixture.run(&["--check"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr_of(&out).contains("select other tests than nextest's own reading"),
        "{}",
        stderr_of(&out)
    );
}

#[test]
fn a_kind_filter_not_on_one_single_quoted_line_is_refused() {
    let config = TWO_KINDS.replace("'binary(b)'", "\"binary(b)\"");
    for args in [&["--check"][..], &["--filter", "b"][..]] {
        let fixture = Fixture::new(&config)
            .listing("all", &["t1", "t2"])
            .listing("kind-a", &["t1"])
            .listing("kind-b", &["t2"])
            .listing("union", &["t1", "t2"]);
        let out = fixture.run(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(
            stderr_of(&out)
                .contains("[profile.kind-b] in .config/nextest.toml has no single default-filter"),
            "{args:?}: {}",
            stderr_of(&out)
        );
    }
}

#[test]
fn a_config_with_no_kind_is_refused() {
    let fixture = Fixture::new("[profile.default]\nfail-fast = false\n").listing("all", &["t1"]);
    let out = fixture.run(&["--check"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr_of(&out).contains("declares no [profile.kind-<kind>]"),
        "{}",
        stderr_of(&out)
    );
}

#[test]
fn filter_prints_the_union_of_the_named_kinds() {
    let fixture = Fixture::new(TWO_KINDS);
    let out = fixture.run(&["--filter", "b,a"]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "(binary(b)) | (binary(a))\n");
    assert!(fixture.calls().is_empty());

    let out = fixture.run(&["--filter", "c"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr_of(&out).contains("no kind c (kinds: a,b)"),
        "{}",
        stderr_of(&out)
    );
}

#[test]
fn the_repository_declares_the_unit_contract_and_e2e_kinds() {
    let out = common::cleared_env::command(repo_root().join("scripts/test-kinds.sh"))
        .args(["--filter", "unit,contract,e2e"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr_of(&out));
    let union = stdout_of(&out);
    for selector in ["binary(source)", "binary(sync)", "binary(scenario)"] {
        assert!(union.contains(selector), "{union}");
    }
}
