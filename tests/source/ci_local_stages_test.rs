//! `scripts/ci-local.sh` is the one script CI, the release gate, the
//! pre-push hook and every contributor run. This pins its `--stages`
//! selector: the no-flag invocation still runs every default stage, in the
//! same order, with the same header text and the same terminal line;
//! `--stages=drift` isolates the regenerate-and-diff block, exiting non-zero
//! and naming the remedy when regeneration disagrees with the committed
//! tree; the windows stage skips loudly, printing the install command,
//! whenever the target isn't there — never a hard failure, because
//! ci-checks.yml's windows-check job already owns Windows compile and lint
//! truth authoritatively; a subset run's terminal line names the stages that ran,
//! so it can never be mistaken for a full gate by a reader holding only the
//! log; the windows-wine stage runs only when named; the ambient-autocrlf
//! stage runs the suite under a system config that converts line endings and
//! leaves the tree as it found it; and every `cargo test` it runs sees
//! `TMPDIR` behind a symlink made inside the one it was handed, except on a
//! host that cannot make one, which says so. `--tier=seat` and
//! `--tier=landing` split the default stages between them, each once, and
//! say which tier ran on the terminal line.
//!
//! Every test drives the real script as a subprocess with a stub `cargo` and
//! `rustup` on `PATH` (and, for the wine stage's wiring, a stub
//! `windows-wine.sh` beside a copy of it), so a stage's *shape* — which
//! header prints, in what order, on what exit code — is pinned without paying
//! for a real build or depending on whether this host happens to have the
//! Windows target installed. `#![cfg(unix)]`: the script under test is a
//! `#!/usr/bin/env bash` file, so every helper here exists for a target this
//! suite already can't run on; a per-test `#[cfg(unix)]` would strand them
//! all as dead code on the one platform that denies warnings on the host
//! target.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::common;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn ci_local_sh() -> PathBuf {
    repo_root().join("scripts/ci-local.sh")
}

const STUB_CARGO: &str = "#!/bin/sh\n\
printf 'STUB_CARGO: %s\\n' \"$*\"\n\
case \" $* \" in *\" --example generate-explain \"*) [ -n \"${CI_LOCAL_TEST_DRIFT_FILE:-}\" ] && printf 'drift\\n' >> \"$CI_LOCAL_TEST_DRIFT_FILE\";; esac\n\
exit 0\n";

// `rustup target list --installed` is queried live at runtime rather than
// baked into the stub file, so one stub serves both the installed and
// missing-target scenarios via CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED.
const STUB_RUSTUP: &str = "#!/bin/sh\n\
if [ \"$*\" = \"target list --installed\" ] && [ -n \"${CI_LOCAL_TEST_RUSTUP_LIST_FAILS:-}\" ]; then\n\
    exit 1\n\
fi\n\
if [ \"$*\" = \"target list --installed\" ]; then\n\
    if [ \"${CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED:-1}\" = \"1\" ]; then\n\
        echo x86_64-pc-windows-msvc\n\
    fi\n\
    if [ \"${CI_LOCAL_TEST_APPLE_TARGET_INSTALLED:-1}\" = \"1\" ]; then\n\
        echo aarch64-apple-darwin\n\
    fi\n\
    if [ -n \"${CI_LOCAL_TEST_RUSTUP_TAIL:-}\" ]; then\n\
        seq 1 200000 || exit $?\n\
    fi\n\
    exit 0\n\
fi\n\
exit 0\n";

/// Logs its argv and runs nothing, so no stage reaches a real model run; it
/// exits `$CI_LOCAL_TEST_MODEL_EXIT`, 0 by default.
const STUB_SYSTEMD_RUN: &str = "#!/bin/sh\n\
printf 'STUB_SYSTEMD_RUN: %s\\n' \"$*\"\n\
exit \"${CI_LOCAL_TEST_MODEL_EXIT:-0}\"\n";

/// A directory holding stub `cargo`, `rustup` and `systemd-run` binaries
/// that log their argv. Prepend it to `PATH` so `scripts/ci-local.sh` never
/// reaches a real build or model run, or depends on this host's installed
/// targets.
fn stub_bin_dir() -> tempfile::TempDir {
    let dir = common::tempdir().expect("tempdir");
    for (name, body) in [
        ("cargo", STUB_CARGO),
        ("rustup", STUB_RUSTUP),
        ("systemd-run", STUB_SYSTEMD_RUN),
    ] {
        let path = dir.path().join(name);
        common::write_executable(&path, body);
    }
    dir
}

/// A fresh git repo with the artifact directories the drift stage diffs,
/// each holding one committed placeholder, the generated refusals and
/// findings pages, and the refusal census — isolated from the real repoweave checkout, so a test that induces drift
/// never touches a tracked file this suite did not create.
fn fixture_repo() -> tempfile::TempDir {
    let dir = common::tempdir().expect("tempdir");
    let root = dir.path();
    for sub in [
        "docs/reference/explain",
        "docs/reference/schemas",
        "docs/reference/prime",
    ] {
        std::fs::create_dir_all(root.join(sub)).unwrap();
        std::fs::write(root.join(sub).join("placeholder.txt"), "generated\n").unwrap();
    }
    std::fs::write(root.join("docs/reference/refusals.md"), "generated\n").unwrap();
    std::fs::write(
        root.join("docs/reference/doctor-findings.md"),
        "generated\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("docs/internals")).unwrap();
    std::fs::write(
        root.join("docs/internals/refusal-census.tsv"),
        "generated\n",
    )
    .unwrap();
    common::git_in(root, &["init", "-q", "--initial-branch=main"]);
    common::git_in(root, &["config", "user.email", "test@test.com"]);
    common::git_in(root, &["config", "user.name", "Test"]);
    common::git_in(root, &["add", "-A"]);
    common::git_in(root, &["commit", "-q", "-m", "init"]);
    dir
}

fn run_ci_local(cwd: &Path, stub_bin: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
    run_script(&ci_local_sh(), cwd, stub_bin, args, extra_env)
}

fn run_script(
    script: &Path,
    cwd: &Path,
    stub_bin: &Path,
    args: &[&str],
    extra_env: &[(&str, &str)],
) -> Output {
    let real_path = std::env::var("PATH").unwrap_or_default();
    let path = format!("{}:{real_path}", stub_bin.display());
    let mut cmd = Command::new(script);
    cmd.args(args).current_dir(cwd).env("PATH", path);
    cmd.env_remove("CI_LOCAL_TEST_DRIFT_FILE");
    cmd.env_remove("CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED");
    cmd.env_remove("CI_LOCAL_TEST_WINE_EXIT");
    // The ambient-autocrlf stage sets this for the suite running this test;
    // inherited, it would read as the script setting it for a stage that
    // does not.
    cmd.env_remove("GIT_CONFIG_SYSTEM");
    // The gate exports its thread count to the suite running this test;
    // inherited, it would stand in for the count the script derives.
    cmd.env_remove("RUST_TEST_THREADS");
    common::unqueued_gate(&mut cmd);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.output().expect("ci-local.sh should run")
}

fn stdout_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

const AMBIENT_AUTOCRLF_HEADER: &str =
    "==> cargo test --release --no-fail-fast --features test-pause \
     (ambient core.autocrlf=true, as Git for Windows installs it)";

const NO_TEST_PAUSE_HEADER: &str = "==> cargo test --no-fail-fast --test test_pause_build \
     -- --include-ignored (built as releases build it: without test-pause)";

const HEADERS_IN_ORDER: &[&str] = &[
    "==> cargo fmt --all -- --check",
    "==> cargo clippy --all-targets -- -D warnings",
    "==> cargo clippy --all-targets --features test-pause -- -D warnings",
    "==> cargo check --locked --manifest-path model/Cargo.toml --all-targets",
    "==> cargo clippy --locked --manifest-path model/Cargo.toml --all-targets -- -D warnings",
    "==> cargo doc --no-deps --document-private-items --lib --bins --examples (rustdoc warnings deny)",
    "==> explain artifacts up to date (no drift after regeneration)",
    "==> cargo check --locked --all-targets --features test-pause --target x86_64-pc-windows-msvc",
    "==> cargo clippy --locked --all-targets --target x86_64-pc-windows-msvc -- -D warnings",
    "==> cargo check --locked --all-targets --features test-pause --target aarch64-apple-darwin",
    "==> cargo clippy --locked --all-targets --target aarch64-apple-darwin -- -D warnings",
    "==> cargo test --release --no-fail-fast --features test-pause",
    AMBIENT_AUTOCRLF_HEADER,
    NO_TEST_PAUSE_HEADER,
];

/// Argv a `==> cargo ...` header claims to run: `cargo ` stripped, and any
/// trailing parenthetical annotation (the doc stage's `(rustdoc warnings
/// deny)`) cut off. `None` for a header that isn't a `cargo` echo at all —
/// the drift stage's header names what the stage checks, not the command it
/// runs, so it carries no claim this can compare against an invocation.
fn cargo_args_claimed_by(header: &str) -> Option<&str> {
    let args = header.strip_prefix("==> cargo ")?;
    Some(match args.find(" (") {
        Some(i) => &args[..i],
        None => args,
    })
}

/// `HEADERS_IN_ORDER`'s substring search only proves a header's text exists
/// somewhere in `stdout`; it cannot tell that from a command that has
/// drifted underneath an unchanged header, since the old header text is
/// still there to find. This instead pairs each `cargo`-echoing header with
/// the STUB_CARGO line logged before the next header and asserts the two
/// name the same argv — the direction a header and its command actually
/// disagree.
///
/// Scope: covers only headers `cargo_args_claimed_by` recognizes — every one
/// but drift's, whose header is prose, not a command echo, and is outside
/// what this can see.
fn assert_cargo_headers_agree_with_invocations(stdout: &str) {
    let positions: Vec<(usize, &str)> = HEADERS_IN_ORDER
        .iter()
        .filter_map(|h| stdout.find(h).map(|pos| (pos, *h)))
        .collect();
    let mut compared = 0;
    for (i, &(pos, header)) in positions.iter().enumerate() {
        let Some(claimed) = cargo_args_claimed_by(header) else {
            continue;
        };
        let end = positions.get(i + 1).map_or(stdout.len(), |&(p, _)| p);
        let logged = stdout[pos..end]
            .lines()
            .find_map(|line| line.strip_prefix("STUB_CARGO: "))
            .unwrap_or_else(|| {
                panic!(
                    "header {header:?} has no STUB_CARGO invocation before the next header:\n{stdout}"
                )
            });
        assert_eq!(
            logged, claimed,
            "header {header:?} claims `cargo {claimed}` but the logged invocation was `cargo {logged}`"
        );
        compared += 1;
    }
    // `positions` only holds headers `stdout.find` actually located; a header
    // that silently stopped printing would just shrink that list, and the
    // loop above would compare fewer pairs without saying so. Cross-check
    // the count against `HEADERS_IN_ORDER` itself, which doesn't depend on
    // what `stdout` contains.
    let claimable = HEADERS_IN_ORDER
        .iter()
        .filter(|h| cargo_args_claimed_by(h).is_some())
        .count();
    assert_eq!(
        compared, claimable,
        "expected {claimable} header/invocation comparisons, only made {compared} — a cargo-echoing header went unchecked:\n{stdout}"
    );
}

/// A stage whose header line goes missing from `stdout` altogether — the
/// clippy header is absent here, its STUB_CARGO line along with it — leaves
/// every present header/invocation pair still agreeing, so the loop's own
/// `assert_eq!` has nothing to object to. Only the comparison count catches
/// the drop.
#[test]
#[should_panic(expected = "expected 13 header/invocation comparisons")]
fn header_invocation_floor_catches_a_header_the_position_scan_never_finds() {
    let stdout = "\n==> cargo check\nSTUB_CARGO: check\n\
\n==> cargo check --locked --all-targets --target x86_64-pc-windows-msvc\nSTUB_CARGO: check --locked --all-targets --target x86_64-pc-windows-msvc\n\
\n==> cargo clippy --locked --all-targets --target x86_64-pc-windows-msvc -- -D warnings\nSTUB_CARGO: clippy --locked --all-targets --target x86_64-pc-windows-msvc -- -D warnings\n\
\n==> cargo test --release\nSTUB_CARGO: test --release\n\
\n==> cargo doc --no-deps (rustdoc warnings deny)\nSTUB_CARGO: doc --no-deps\n\
\n==> cargo fmt --all -- --check\nSTUB_CARGO: fmt --all -- --check\n\
\n==> explain artifacts up to date (no drift after regeneration)\n";
    assert_cargo_headers_agree_with_invocations(stdout);
}

#[test]
fn default_run_executes_every_default_stage_in_order() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(fixture.path(), stub.path(), &[], &[]);
    assert!(
        out.status.success(),
        "default run should pass on a clean fixture: {}",
        stderr_of(&out)
    );
    let stdout = stdout_of(&out);

    let mut positions = Vec::new();
    for h in HEADERS_IN_ORDER {
        let pos = stdout
            .find(h)
            .unwrap_or_else(|| panic!("missing header {h:?} in:\n{stdout}"));
        positions.push(pos);
    }
    assert!(
        positions.windows(2).all(|w| w[0] < w[1]),
        "headers out of order:\n{stdout}"
    );
    assert!(
        stdout.trim_end().ends_with("All checks passed."),
        "missing final success line:\n{stdout}"
    );
    assert_eq!(
        stdout.matches("STUB_CARGO:").count(),
        HEADERS_IN_ORDER.len(),
        "expected one cargo invocation per header:\n{stdout}"
    );
    assert_cargo_headers_agree_with_invocations(&stdout);
}

#[test]
fn stages_flag_fmt_only_runs_fmt_and_nothing_else() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(fixture.path(), stub.path(), &["--stages=fmt"], &[]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(stdout.contains("==> cargo fmt --all -- --check"));
    for h in &HEADERS_IN_ORDER[1..] {
        assert!(!stdout.contains(h), "unexpected header {h:?} in:\n{stdout}");
    }
    assert_eq!(stdout.matches("STUB_CARGO:").count(), 1);
    assert!(stdout.contains("STUB_CARGO: fmt --all -- --check"));
    assert!(
        stdout
            .trim_end()
            .ends_with("All checks passed (stages: fmt)."),
        "subset run should name the stage it ran, not print the full-gate line:\n{stdout}"
    );
}

#[test]
fn stages_flag_drift_only_skips_every_other_stage() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(fixture.path(), stub.path(), &["--stages=drift"], &[]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    let drift = "==> explain artifacts up to date (no drift after regeneration)";
    assert!(stdout.contains(drift));
    for h in HEADERS_IN_ORDER.iter().filter(|h| **h != drift) {
        assert!(!stdout.contains(h), "unexpected header {h:?} in:\n{stdout}");
    }
    assert_eq!(stdout.matches("STUB_CARGO:").count(), 1);
    assert!(stdout.contains(
        "STUB_CARGO: run --release --features test-pause --quiet --example generate-explain"
    ));
    assert!(
        stdout
            .trim_end()
            .ends_with("All checks passed (stages: drift)."),
        "subset run should name the stage it ran, not print the full-gate line:\n{stdout}"
    );
}

/// The regression this suite exists to catch: a subset run's terminal line
/// must not be the same string a full run prints. `default_run_executes_every_default_stage_in_order`
/// pins the full-run line as exactly `All checks passed.`; this pins that no
/// subset invocation ever produces that same line, so a log holding only the
/// terminal output can always tell the two apart.
#[test]
fn subset_run_terminal_line_never_equals_the_full_run_line() {
    let stub = stub_bin_dir();
    for stages in ["fmt", "drift", "windows", "fmt,drift"] {
        let fixture = fixture_repo();
        let out = run_ci_local(
            fixture.path(),
            stub.path(),
            &[&format!("--stages={stages}")],
            &[("CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED", "1")],
        );
        assert!(out.status.success(), "{}", stderr_of(&out));
        let stdout = stdout_of(&out);
        let terminal_line = stdout.trim_end().lines().last().unwrap_or("");
        assert_ne!(
            terminal_line, "All checks passed.",
            "--stages={stages} produced the same terminal line as a full run:\n{stdout}"
        );
    }
}

/// Naming every stage explicitly, out of order, is a full run in substance —
/// it should get the plain line a no-flag invocation gets, not a stages-list
/// line that would (falsely) suggest something was left out.
#[test]
fn stages_flag_naming_every_default_stage_explicitly_gets_the_full_run_line() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=drift,fmt,doc,model-build,clippy,no-test-pause,test-ambient-autocrlf,test,apple,windows"],
        &[("CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED", "1")],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(
        stdout.trim_end().ends_with("All checks passed."),
        "naming every default stage should print the full-run line:\n{stdout}"
    );
    assert_eq!(
        stdout.matches("STUB_CARGO:").count(),
        HEADERS_IN_ORDER.len()
    );
}

#[test]
fn unknown_stage_is_rejected_before_anything_runs() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(fixture.path(), stub.path(), &["--stages=bogus"], &[]);
    assert!(!out.status.success(), "bogus stage should be refused");
    assert!(stderr_of(&out).contains("unknown stage: bogus"));
    assert!(
        !stdout_of(&out).contains("STUB_CARGO:"),
        "no stage should have run: {}",
        stdout_of(&out)
    );
}

#[test]
fn drift_stage_exits_non_zero_and_names_the_remedy_on_real_drift() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let drift_target = fixture
        .path()
        .join("docs/reference/explain/placeholder.txt");
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=drift"],
        &[(
            "CI_LOCAL_TEST_DRIFT_FILE",
            drift_target.to_str().expect("utf8 fixture path"),
        )],
    );
    assert!(
        !out.status.success(),
        "drift should fail the stage, got: {}",
        stdout_of(&out)
    );
    assert!(stderr_of(&out).contains(
        "explain artifacts changed by regeneration — commit them (this check compares the regenerated docs/reference/explain, docs/reference/schemas, docs/reference/prime, docs/reference/refusals.md, docs/reference/doctor-findings.md and docs/internals/refusal-census.tsv against the index; it does not inspect files the generator does not write; an entry of doctor-findings.md that the state-to-choices table generates is changed in the table, not in the page)"
    ));
}

/// The refusals page is generated too, so a regeneration that changes it is
/// drift the stage reports.
#[test]
fn drift_stage_reports_a_regenerated_refusals_page() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let drift_target = fixture.path().join("docs/reference/refusals.md");
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=drift"],
        &[(
            "CI_LOCAL_TEST_DRIFT_FILE",
            drift_target.to_str().expect("utf8 fixture path"),
        )],
    );
    assert!(
        !out.status.success(),
        "a regenerated refusals page should fail the stage, got: {}",
        stdout_of(&out)
    );
    assert!(stderr_of(&out).contains("explain artifacts changed by regeneration"));
}

/// The refusal census is generated, so a regeneration that changes it is drift
/// the stage reports.
#[test]
fn drift_stage_reports_a_regenerated_refusal_census() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let drift_target = fixture.path().join("docs/internals/refusal-census.tsv");
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=drift"],
        &[(
            "CI_LOCAL_TEST_DRIFT_FILE",
            drift_target.to_str().expect("utf8 fixture path"),
        )],
    );
    assert!(
        !out.status.success(),
        "a regenerated refusal census should fail the stage, got: {}",
        stdout_of(&out)
    );
    assert!(stderr_of(&out).contains("explain artifacts changed by regeneration"));
}

/// The findings page carries entries the generator writes, so a regeneration
/// that changes it is drift the stage reports.
#[test]
fn drift_stage_reports_a_regenerated_findings_page() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let drift_target = fixture.path().join("docs/reference/doctor-findings.md");
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=drift"],
        &[(
            "CI_LOCAL_TEST_DRIFT_FILE",
            drift_target.to_str().expect("utf8 fixture path"),
        )],
    );
    assert!(
        !out.status.success(),
        "a regenerated findings page should fail the stage, got: {}",
        stdout_of(&out)
    );
    assert!(stderr_of(&out).contains("explain artifacts changed by regeneration"));
}

#[test]
fn drift_stage_passes_when_regeneration_matches_the_committed_tree() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(fixture.path(), stub.path(), &["--stages=drift"], &[]);
    assert!(out.status.success(), "{}", stderr_of(&out));
}

#[test]
fn windows_stage_runs_the_cross_check_when_the_target_is_installed() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=windows"],
        &[("CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED", "1")],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(stdout.contains(
        "STUB_CARGO: check --locked --all-targets --features test-pause --target x86_64-pc-windows-msvc"
    ));
    assert!(stdout.contains(
        "STUB_CARGO: clippy --locked --all-targets --target x86_64-pc-windows-msvc -- -D warnings"
    ));
    assert!(
        !stdout.contains("windows cross-check skipped"),
        "should not skip when the target is installed:\n{stdout}"
    );
}

#[test]
fn windows_stage_skips_loudly_with_the_install_command_when_the_target_is_missing() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=windows"],
        &[("CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED", "0")],
    );
    assert!(
        out.status.success(),
        "a missing target should skip, not fail: {}",
        stderr_of(&out)
    );
    let stdout = stdout_of(&out);
    assert!(
        stdout.contains(
            "windows cross-check skipped: x86_64-pc-windows-msvc not installed — rustup target add x86_64-pc-windows-msvc"
        ),
        "missing the loud skip line with its remedy:\n{stdout}"
    );
    assert!(
        !stdout.contains("STUB_CARGO:"),
        "neither cross-target command should have run:\n{stdout}"
    );
}

#[test]
fn apple_stage_runs_the_cross_check_when_the_target_is_installed() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=apple"],
        &[("CI_LOCAL_TEST_APPLE_TARGET_INSTALLED", "1")],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(stdout.contains(
        "STUB_CARGO: check --locked --all-targets --features test-pause --target aarch64-apple-darwin"
    ));
    assert!(stdout.contains(
        "STUB_CARGO: clippy --locked --all-targets --target aarch64-apple-darwin -- -D warnings"
    ));
    assert!(
        !stdout.contains("apple cross-check skipped"),
        "should not skip when the target is installed:\n{stdout}"
    );
}

#[test]
fn apple_stage_skips_loudly_with_the_install_command_when_the_target_is_missing() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=apple"],
        &[("CI_LOCAL_TEST_APPLE_TARGET_INSTALLED", "0")],
    );
    assert!(
        out.status.success(),
        "a missing target should skip, not fail: {}",
        stderr_of(&out)
    );
    let stdout = stdout_of(&out);
    assert!(
        stdout.contains(
            "apple cross-check skipped: aarch64-apple-darwin not installed — rustup target add aarch64-apple-darwin"
        ),
        "missing the loud skip line with its remedy:\n{stdout}"
    );
    assert!(
        !stdout.contains("STUB_CARGO:"),
        "neither cross-target command should have run:\n{stdout}"
    );
}

/// A reader that stops at its match must not be what decides whether a
/// stage runs: the stub writes each installed target and then a long tail, so
/// a `grep -q` on a pipe exits while rustup is still writing.
#[test]
fn a_cross_check_runs_when_its_target_is_listed_before_a_long_tail() {
    for (stage, target) in [
        ("windows", "x86_64-pc-windows-msvc"),
        ("apple", "aarch64-apple-darwin"),
    ] {
        let fixture = fixture_repo();
        let stub = stub_bin_dir();
        let out = run_ci_local(
            fixture.path(),
            stub.path(),
            &[&format!("--stages={stage}")],
            &[("CI_LOCAL_TEST_RUSTUP_TAIL", "1")],
        );
        assert!(out.status.success(), "{}", stderr_of(&out));
        let stdout = stdout_of(&out);
        assert!(
            stdout.contains(&format!(
                "STUB_CARGO: check --locked --all-targets --features test-pause --target {target}"
            )),
            "the {stage} stage skipped although {target} is installed:\n{stdout}"
        );
    }
}

#[test]
fn a_cross_check_that_cannot_read_the_installed_targets_says_so() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=windows,apple"],
        &[("CI_LOCAL_TEST_RUSTUP_LIST_FAILS", "1")],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    for stage in ["windows", "apple"] {
        assert!(
            stdout.contains(&format!(
                "{stage} cross-check skipped: the installed targets could not be read"
            )),
            "{stdout}"
        );
    }
    assert!(!stdout.contains("not installed"), "{stdout}");
    assert!(!stdout.contains("STUB_CARGO:"), "{stdout}");
}

const WINE_HEADER: &str = "==> test suite under Wine as x86_64-pc-windows-gnu binaries";

/// `scripts/ci-local.sh` copied beside a stub `windows-wine.sh` that logs
/// its call and exits with `CI_LOCAL_TEST_WINE_EXIT`, so the stage's wiring
/// is observed without the real script's downloads.
fn ci_local_beside_a_stub_wine_script() -> (tempfile::TempDir, PathBuf) {
    let dir = common::tempdir().expect("tempdir");
    let scripts = dir.path().join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    let ci_local = scripts.join("ci-local.sh");
    common::copy_executable(&ci_local_sh(), &ci_local);
    let wine = scripts.join("windows-wine.sh");
    common::write_executable(
        &wine,
        "#!/bin/sh\nprintf 'STUB_WINDOWS_WINE: %s\\n' \"$*\"\nexit \"${CI_LOCAL_TEST_WINE_EXIT:-0}\"\n",
    );
    (dir, ci_local)
}

#[test]
fn default_run_never_runs_the_wine_stage() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let (_scripts, ci_local) = ci_local_beside_a_stub_wine_script();
    let out = run_script(&ci_local, fixture.path(), stub.path(), &[], &[]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(
        !stdout.contains("STUB_WINDOWS_WINE") && !stdout.contains(WINE_HEADER),
        "the default run reached the opt-in wine stage:\n{stdout}"
    );
    assert!(
        stdout.trim_end().ends_with("All checks passed."),
        "{stdout}"
    );
}

#[test]
fn wine_stage_runs_its_script_when_named() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let (_scripts, ci_local) = ci_local_beside_a_stub_wine_script();
    let out = run_script(
        &ci_local,
        fixture.path(),
        stub.path(),
        &["--stages=windows-wine"],
        &[],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(stdout.contains(WINE_HEADER), "{stdout}");
    assert_eq!(stdout.matches("STUB_WINDOWS_WINE:").count(), 1, "{stdout}");
    assert!(!stdout.contains("STUB_CARGO:"), "{stdout}");
    assert!(
        stdout
            .trim_end()
            .ends_with("All checks passed (stages: windows-wine)."),
        "{stdout}"
    );
}

#[test]
fn a_red_wine_stage_fails_the_run() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let (_scripts, ci_local) = ci_local_beside_a_stub_wine_script();
    let out = run_script(
        &ci_local,
        fixture.path(),
        stub.path(),
        &["--stages=windows-wine"],
        &[("CI_LOCAL_TEST_WINE_EXIT", "1")],
    );
    assert!(!out.status.success(), "{}", stdout_of(&out));
    assert!(!stdout_of(&out).contains("All checks passed"));
}

/// As many stages ran as a full gate has, so a count would call this the full
/// gate; one of them is the opt-in stage standing in for a default one that
/// never ran.
#[test]
fn the_wine_stage_cannot_stand_in_for_a_default_stage_on_the_terminal_line() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let (_scripts, ci_local) = ci_local_beside_a_stub_wine_script();
    let out = run_script(
        &ci_local,
        fixture.path(),
        stub.path(),
        &["--stages=windows,test,test-ambient-autocrlf,no-test-pause,clippy,doc,fmt,windows-wine"],
        &[("CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED", "1")],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert_eq!(
        stdout.trim_end().lines().last().unwrap_or(""),
        "All checks passed (stages: fmt,clippy,doc,windows,test,test-ambient-autocrlf,no-test-pause,windows-wine).",
        "{stdout}"
    );
}

#[test]
fn wine_stage_refuses_with_the_install_command_when_the_target_is_missing() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=windows-wine"],
        &[("CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED", "1")],
    );
    assert!(!out.status.success(), "{}", stdout_of(&out));
    assert!(stdout_of(&out).contains(WINE_HEADER), "{}", stdout_of(&out));
    assert!(
        stderr_of(&out).contains(
            "windows-wine: x86_64-pc-windows-gnu is not installed — rustup target add x86_64-pc-windows-gnu"
        ),
        "{}",
        stderr_of(&out)
    );
    assert!(
        !stdout_of(&out).contains("STUB_CARGO:"),
        "{}",
        stdout_of(&out)
    );
}

const STUB_CARGO_RECORDING_GIT_CONFIG: &str = "#!/bin/sh\n\
autocrlf=$(git config --get core.autocrlf || echo unset)\n\
printf '%s\\t%s\\t%s\\n' \"$*\" \"${GIT_CONFIG_SYSTEM:-unset}\" \"$autocrlf\" >> \"$CI_LOCAL_TEST_GIT_CONFIG_LOG\"\n\
exit \"${CI_LOCAL_TEST_CARGO_EXIT:-0}\"\n";

/// What one stub `cargo test` saw of git's config.
struct SeenGitConfig {
    argv: String,
    /// `GIT_CONFIG_SYSTEM`, or `None` where it was unset.
    system: Option<PathBuf>,
    /// `core.autocrlf` as git read it in the run's working directory.
    autocrlf: String,
}

/// Runs the script over `cwd` with a stub `cargo` recording, for every
/// `cargo test`, its argv, `GIT_CONFIG_SYSTEM`, and the `core.autocrlf` git
/// reads there. The host's global config is emptied for the run; its system
/// config still reaches a stage that sets none, so only the ambient stage's
/// `core.autocrlf` is one a test can assert on.
fn run_recording_git_config(
    cwd: &Path,
    args: &[&str],
    cargo_exit: &str,
) -> (Vec<SeenGitConfig>, Output) {
    let stub = stub_bin_dir();
    common::write_executable(&stub.path().join("cargo"), STUB_CARGO_RECORDING_GIT_CONFIG);
    let log_dir = common::tempdir().expect("tempdir");
    let log = log_dir.path().join("seen");
    let out = run_ci_local(
        cwd,
        stub.path(),
        args,
        &[
            ("CI_LOCAL_TEST_GIT_CONFIG_LOG", log.to_str().unwrap()),
            ("CI_LOCAL_TEST_CARGO_EXIT", cargo_exit),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ],
    );
    let seen = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            assert_eq!(fields.len(), 3, "unparseable stub record {line:?}");
            SeenGitConfig {
                argv: fields[0].to_owned(),
                system: (fields[1] != "unset").then(|| PathBuf::from(fields[1])),
                autocrlf: fields[2].to_owned(),
            }
        })
        .filter(|seen| seen.argv.split(' ').next() == Some("test"))
        .collect();
    (seen, out)
}

/// The default run's second `cargo test` reads `core.autocrlf=true` from a
/// system config of the stage's own, which is gone once it is done; the
/// others are given none.
#[test]
fn the_ambient_autocrlf_stage_runs_the_suite_under_a_system_config_that_converts() {
    let fixture = fixture_repo();
    let (seen, out) = run_recording_git_config(fixture.path(), &[], "0");
    assert!(out.status.success(), "{}", stderr_of(&out));
    let [plain, ambient, unfeatured] = &seen[..] else {
        panic!(
            "expected three `cargo test` runs; the stub saw {:?}",
            seen.iter().map(|s| &s.argv).collect::<Vec<_>>()
        );
    };
    for (stage, run) in [("test", plain), ("no-test-pause", unfeatured)] {
        assert_eq!(
            run.system, None,
            "the {stage} stage must not set a system config"
        );
    }
    let system = ambient
        .system
        .as_ref()
        .expect("the ambient-autocrlf stage must set GIT_CONFIG_SYSTEM");
    assert_eq!(
        ambient.autocrlf, "true",
        "git under the ambient-autocrlf stage must read core.autocrlf=true"
    );
    assert!(
        !system.exists(),
        "the stage left its system config at {}",
        system.display()
    );
}

/// The stage only reads the tree, so it runs over uncommitted work and
/// leaves it as it was.
#[test]
fn the_ambient_autocrlf_stage_runs_over_a_dirty_tree_and_leaves_it_alone() {
    let fixture = fixture_repo();
    let tracked = fixture
        .path()
        .join("docs/reference/explain/placeholder.txt");
    std::fs::write(&tracked, "edited\n").unwrap();
    std::fs::write(fixture.path().join("untracked.txt"), "new\n").unwrap();
    let before = common::git_in(fixture.path(), &["status", "--porcelain"]);

    let (seen, out) =
        run_recording_git_config(fixture.path(), &["--stages=test-ambient-autocrlf"], "0");

    assert!(out.status.success(), "{}", stderr_of(&out));
    assert_eq!(seen.len(), 1, "the stage must run the suite once");
    assert_eq!(std::fs::read_to_string(&tracked).unwrap(), "edited\n");
    assert_eq!(
        common::git_in(fixture.path(), &["status", "--porcelain"]),
        before,
        "the stage changed the working tree"
    );
}

/// A red suite under the ambient config is the run's status, and the
/// stage's system config is still removed.
#[test]
fn a_red_suite_under_the_ambient_config_is_the_runs_status_and_leaves_no_config() {
    let fixture = fixture_repo();
    let (seen, out) =
        run_recording_git_config(fixture.path(), &["--stages=test-ambient-autocrlf"], "3");
    assert_eq!(
        out.status.code(),
        Some(3),
        "cargo's status must be the run's: {}",
        stdout_of(&out)
    );
    assert!(!stdout_of(&out).contains("All checks passed"));
    let system = seen[0]
        .system
        .as_ref()
        .expect("the stage must set GIT_CONFIG_SYSTEM");
    assert!(
        !system.exists(),
        "the red stage left its system config at {}",
        system.display()
    );
}

const STUB_CARGO_RECORDING_TMPDIR: &str = "#!/bin/sh\n\
if [ -L \"$TMPDIR\" ]; then kind=link; target=$(readlink \"$TMPDIR\"); else kind=dir; target=; fi\n\
printf '%s\\t%s\\t%s\\t%s\\n' \"$*\" \"$kind\" \"$TMPDIR\" \"$target\" >> \"$CI_LOCAL_TEST_TMPDIR_LOG\"\n\
exit \"${CI_LOCAL_TEST_CARGO_EXIT:-0}\"\n";

/// What one stub `cargo` invocation saw of `$TMPDIR`.
struct SeenTmpdir {
    argv: String,
    is_link: bool,
    tmpdir: PathBuf,
    link_target: PathBuf,
}

/// Runs the script over `cwd` with `handed` as its `TMPDIR` and a stub
/// `cargo` recording, for every invocation, its argv and the `TMPDIR` it was
/// given. `extra_stub` adds further stubs beside it.
fn run_recording_tmpdir(
    cwd: &Path,
    handed: &Path,
    args: &[&str],
    cargo_exit: &str,
    extra_stub: &[(&str, &str)],
) -> (Vec<SeenTmpdir>, Output) {
    run_recording(
        cwd,
        &[("TMPDIR", handed.to_str().unwrap())],
        &[],
        args,
        cargo_exit,
        extra_stub,
    )
}

/// [`run_recording_tmpdir`] with `env` set and `unset` removed from the
/// script's environment, in place of handing it a `TMPDIR`.
fn run_recording(
    cwd: &Path,
    env: &[(&str, &str)],
    unset: &[&str],
    args: &[&str],
    cargo_exit: &str,
    extra_stub: &[(&str, &str)],
) -> (Vec<SeenTmpdir>, Output) {
    let stub = stub_bin_dir();
    common::write_executable(&stub.path().join("cargo"), STUB_CARGO_RECORDING_TMPDIR);
    for (name, body) in extra_stub {
        common::write_executable(&stub.path().join(name), body);
    }
    let log_dir = common::tempdir().expect("tempdir");
    let log = log_dir.path().join("seen");
    let real_path = std::env::var("PATH").unwrap_or_default();
    let mut cmd = Command::new(ci_local_sh());
    cmd.args(args)
        .current_dir(cwd)
        .env("PATH", format!("{}:{real_path}", stub.path().display()))
        .env("CI_LOCAL_TEST_TMPDIR_LOG", &log)
        .env("CI_LOCAL_TEST_CARGO_EXIT", cargo_exit)
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
    common::unqueued_gate(&mut cmd);
    for var in [
        "CI_LOCAL_TEST_DRIFT_FILE",
        "CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED",
        "CI_LOCAL_TEST_WINE_EXIT",
        "GIT_CONFIG_SYSTEM",
        "RUST_TEST_THREADS",
    ]
    .iter()
    .chain(unset)
    {
        cmd.env_remove(var);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("ci-local.sh should run");
    let seen = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            assert_eq!(fields.len(), 4, "unparseable stub record {line:?}");
            SeenTmpdir {
                argv: fields[0].to_owned(),
                is_link: fields[1] == "link",
                tmpdir: PathBuf::from(fields[2]),
                link_target: PathBuf::from(fields[3]),
            }
        })
        .collect();
    (seen, out)
}

/// With no `TMPDIR` from the runner, the suite's temp root is under the user's
/// cache directory, on the home directory's disk, never `/tmp`, which a host
/// may mount as tmpfs, where no reflink placement is exercised.
#[test]
fn with_no_tmpdir_the_suite_runs_under_the_users_cache_directory() {
    let fixture = fixture_repo();
    let home = common::tempdir().expect("tempdir");
    let (seen, out) = run_recording(
        fixture.path(),
        &[("HOME", home.path().to_str().unwrap())],
        &["TMPDIR", "XDG_CACHE_HOME"],
        &["--stages=test"],
        "0",
        &[],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let root = home.path().join(".cache/rwv-gate-tmp");
    assert_eq!(seen.len(), 1, "{}", stdout_of(&out));
    assert_eq!(
        seen[0].tmpdir.parent().and_then(Path::parent),
        Some(root.as_path()),
        "{}",
        seen[0].tmpdir.display()
    );
}

/// A `TMPDIR` with a `projects/` directory at or above it is refused before
/// any stage runs: rwv run in a fixture there would resolve to that weave.
#[test]
fn a_tmpdir_inside_a_weave_is_refused_before_any_stage_runs() {
    let fixture = fixture_repo();
    let weave = common::tempdir().expect("tempdir");
    std::fs::create_dir_all(weave.path().join("projects")).unwrap();
    let inside = weave.path().join("seat/tmp");
    std::fs::create_dir_all(&inside).unwrap();
    let (seen, out) = run_recording_tmpdir(fixture.path(), &inside, &["--stages=test"], "0", &[]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr_of(&out));
    assert!(
        stderr_of(&out).contains("is inside a weave"),
        "{}",
        stderr_of(&out)
    );
    assert!(seen.is_empty(), "a stage ran: {}", stdout_of(&out));
}

fn entries(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

/// Every `cargo test` the script runs sees `TMPDIR` as a symlink, made inside
/// the `TMPDIR` the script was handed and pointing at a directory beside it,
/// and nothing of it is left once the stage is done.
///
/// The population is read from the runs rather than listed: the default run,
/// asserted to have run `cargo test` once per test stage, so a stage that
/// stopped running the suite fails here rather than leaving nothing to check.
#[test]
fn every_cargo_test_runs_with_tmpdir_behind_a_symlink_inside_the_handed_one() {
    let test_stages = ["test", "test-ambient-autocrlf", "no-test-pause"];
    let fixture = fixture_repo();
    let handed = common::tempdir().expect("tempdir");
    let (seen, out) = run_recording_tmpdir(fixture.path(), handed.path(), &[], "0", &[]);
    assert!(out.status.success(), "{}", stderr_of(&out));

    let tests: Vec<&SeenTmpdir> = seen
        .iter()
        .filter(|s| s.argv.split(' ').next() == Some("test"))
        .collect();
    assert_eq!(
        tests.len(),
        test_stages.len(),
        "expected one `cargo test` per test stage {test_stages:?}; the stub saw {:?}",
        seen.iter().map(|s| &s.argv).collect::<Vec<_>>()
    );
    for (stage, test) in test_stages.iter().zip(tests) {
        assert!(
            test.is_link,
            "{stage:?}: `cargo {}` ran with TMPDIR={} not behind a symlink",
            test.argv,
            test.tmpdir.display()
        );
        let gate_dir = test.tmpdir.parent().unwrap();
        assert_eq!(
            gate_dir.parent(),
            Some(handed.path()),
            "{stage:?}: the link must sit one directory inside the handed TMPDIR, \
             on its filesystem; got {}",
            test.tmpdir.display()
        );
        assert_eq!(
            test.link_target,
            gate_dir.join("real"),
            "{stage:?}: the link must point at the directory beside it"
        );
        assert!(
            entries(handed.path()).is_empty(),
            "{stage:?}: the stage left {:?} in the handed TMPDIR",
            entries(handed.path())
        );
    }
}

/// A red suite under the link is the run's own status, and the link's
/// directory is still removed.
#[test]
fn a_red_cargo_test_under_the_link_is_the_runs_status_and_leaves_nothing_behind() {
    let fixture = fixture_repo();
    let handed = common::tempdir().expect("tempdir");
    let (seen, out) =
        run_recording_tmpdir(fixture.path(), handed.path(), &["--stages=test"], "3", &[]);
    assert_eq!(
        out.status.code(),
        Some(3),
        "cargo's status must be the run's: {}",
        stdout_of(&out)
    );
    assert!(
        seen.len() == 1 && seen[0].is_link,
        "the red run must still have been under the link"
    );
    assert!(
        !stdout_of(&out).contains("All checks passed"),
        "{}",
        stdout_of(&out)
    );
    assert!(
        entries(handed.path()).is_empty(),
        "the red stage left {:?} in the handed TMPDIR",
        entries(handed.path())
    );
}

/// An `ln -s` that copies instead of linking, as Git Bash's does unless MSYS
/// asks for native symlinks, leaves the suite running under the handed
/// `TMPDIR` with a notice saying the comparison it would have checked is not.
#[test]
fn a_host_that_makes_no_symlink_runs_the_suite_under_the_handed_tmpdir_and_says_so() {
    const COPYING_LN: &str = "#!/bin/sh\nshift\ncp -R \"$1\" \"$2\"\n";
    let fixture = fixture_repo();
    let handed = common::tempdir().expect("tempdir");
    let (seen, out) = run_recording_tmpdir(
        fixture.path(),
        handed.path(),
        &["--stages=test"],
        "0",
        &[("ln", COPYING_LN)],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    assert!(
        stderr_of(&out).contains("NOTICE: this host made no symlink"),
        "the fallback must announce itself: {}",
        stderr_of(&out)
    );
    assert!(
        seen.len() == 1 && !seen[0].is_link && seen[0].tmpdir == handed.path(),
        "the suite must run under the handed TMPDIR; the stub saw {}",
        seen.first()
            .map_or("nothing".into(), |s| s.tmpdir.display().to_string())
    );
    assert!(
        entries(handed.path()).is_empty(),
        "the fallback left {:?} in the handed TMPDIR",
        entries(handed.path())
    );
}

/// A compiler cache server started by the first compile of the run inherits
/// that run's per-run `TMPDIR` and outlives it, so the script starts the
/// server itself under the `TMPDIR` it was handed.
#[test]
fn a_compiler_cache_server_is_started_under_the_handed_tmpdir_not_the_per_run_one() {
    let fixture = fixture_repo();
    let handed = common::tempdir().expect("tempdir");
    let log_dir = common::tempdir().expect("tempdir");
    let log = log_dir.path().join("server");
    let stub = stub_bin_dir();
    common::write_executable(
        &stub.path().join("sccache"),
        "#!/bin/sh\nprintf '%s %s\\n' \"$1\" \"$TMPDIR\" >> \"$CI_LOCAL_TEST_SERVER_LOG\"\n",
    );
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=test"],
        &[
            ("TMPDIR", handed.path().to_str().unwrap()),
            ("RUSTC_WRAPPER", "sccache"),
            ("CI_LOCAL_TEST_SERVER_LOG", log.to_str().unwrap()),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    assert_eq!(
        std::fs::read_to_string(&log).unwrap_or_default(),
        format!("--start-server {}\n", handed.path().display()),
        "the server must start once, under the handed TMPDIR"
    );
}

/// The server serves every seat on the host, so stopping one gate by its
/// process group must not reach it: it starts as its own session leader, away
/// from any seat's directory.
#[test]
fn a_compiler_cache_server_starts_in_its_own_session_away_from_the_gate() {
    let fixture = fixture_repo();
    let log_dir = common::tempdir().expect("tempdir");
    let log = log_dir.path().join("server");
    let stub = stub_bin_dir();
    common::write_executable(
        &stub.path().join("sccache"),
        "#!/bin/sh\nprintf '%s %s %s %s\\n' \"$$\" \"$(ps -o sid= -p $$ | tr -d ' ')\" \"$(pwd)\" \"${SCCACHE_IDLE_TIMEOUT:-unset}\" >> \"$CI_LOCAL_TEST_SERVER_LOG\"\n",
    );
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=test"],
        &[
            ("RUSTC_WRAPPER", "sccache"),
            ("CI_LOCAL_TEST_SERVER_LOG", log.to_str().unwrap()),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let logged = std::fs::read_to_string(&log).unwrap_or_default();
    let fields: Vec<&str> = logged.split_whitespace().collect();
    assert_eq!(fields.len(), 4, "one start expected, saw {logged:?}");
    assert_eq!(fields[0], fields[1], "the server must lead its own session");
    assert_eq!(fields[2], "/", "the server must start with cwd at /");
    assert_eq!(
        fields[3], "14400",
        "the server must idle out in hours, not the default ten minutes"
    );
}

/// A compile of the run reaches the cache only through a wrapper that starts
/// the server under the outer `TMPDIR` first, so a server that left mid-run is
/// never replaced by one holding the run's inner `TMPDIR`.
#[test]
fn every_compile_of_a_run_first_ensures_the_cache_server_under_the_outer_tmpdir() {
    let fixture = fixture_repo();
    let handed = common::tempdir().expect("tempdir");
    let log_dir = common::tempdir().expect("tempdir");
    let log = log_dir.path().join("server");
    let stub = stub_bin_dir();
    common::write_executable(
        &stub.path().join("cargo"),
        "#!/bin/sh\n\"$RUSTC_WRAPPER\" rustc -V\n",
    );
    common::write_executable(
        &stub.path().join("sccache"),
        "#!/bin/sh\nprintf '%s | %s\\n' \"$*\" \"$TMPDIR\" >> \"$CI_LOCAL_TEST_SERVER_LOG\"\n",
    );
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=test"],
        &[
            ("TMPDIR", handed.path().to_str().unwrap()),
            ("RUSTC_WRAPPER", "sccache"),
            ("CI_LOCAL_TEST_SERVER_LOG", log.to_str().unwrap()),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let outer = handed.path().display().to_string();
    let logged = std::fs::read_to_string(&log).unwrap_or_default();
    let lines: Vec<&str> = logged.lines().collect();
    assert_eq!(
        lines[..2],
        [
            format!("--start-server | {outer}"),
            format!("--start-server | {outer}")
        ],
        "the gate and the compile must each start the server under the outer TMPDIR: {logged:?}"
    );
    let compile = lines.last().unwrap();
    assert!(
        compile.starts_with("rustc -V | ") && compile.contains("rwv-gate-tmp."),
        "the compile itself must run under the run's own TMPDIR: {logged:?}"
    );
}

const FLOOR_HEADER: &str =
    "==> cargo test --release --no-fail-fast --features test-pause (against the oldest git rwv runs on)";

/// `scripts/ci-local.sh` copied beside a stub `git-floor.sh` whose "built"
/// git answers `git version $CI_LOCAL_TEST_FLOOR_GIT`, and which names
/// release 2.43.0, so the stage's wiring is observed without a download or a
/// build.
fn ci_local_beside_a_stub_floor_script() -> (tempfile::TempDir, PathBuf) {
    let dir = common::tempdir().expect("tempdir");
    let scripts = dir.path().join("scripts");
    let bin = dir.path().join("floor-bin");
    std::fs::create_dir_all(&scripts).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    let ci_local = scripts.join("ci-local.sh");
    common::copy_executable(&ci_local_sh(), &ci_local);
    for (path, body) in [
        (
            scripts.join("git-floor.sh"),
            format!(
                "#!/bin/sh\nif [ \"$1\" = --print-release ]; then echo 2.43.0; else echo '{}'; fi\n",
                bin.display()
            ),
        ),
        (
            bin.join("git"),
            "#!/bin/sh\necho \"git version ${CI_LOCAL_TEST_FLOOR_GIT:-2.43.0}\"\n".to_owned(),
        ),
    ] {
        common::write_executable(&path, body);
    }
    (dir, ci_local)
}

/// The stage downloads and builds a git on first use, so no default run and
/// no tier but release reaches it.
#[test]
fn only_the_named_stage_and_the_release_tier_run_the_git_floor_stage() {
    let stub = stub_bin_dir();
    for (args, runs) in [
        (&[][..], false),
        (&["--tier=seat"][..], false),
        (&["--tier=landing"][..], false),
        (&["--tier=release"][..], true),
        (&["--stages=git-floor"][..], true),
    ] {
        let fixture = fixture_repo();
        let (_scripts, ci_local) = ci_local_beside_a_stub_floor_script();
        let out = run_script(
            &ci_local,
            fixture.path(),
            stub.path(),
            args,
            &[("CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED", "1")],
        );
        assert!(out.status.success(), "{args:?}: {}", stderr_of(&out));
        assert_eq!(
            stdout_of(&out).contains(FLOOR_HEADER),
            runs,
            "{args:?}:\n{}",
            stdout_of(&out)
        );
    }
}

#[test]
fn the_git_floor_stage_runs_the_suite_with_the_floor_git_first_on_path() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let (_scripts, ci_local) = ci_local_beside_a_stub_floor_script();
    let out = run_script(
        &ci_local,
        fixture.path(),
        stub.path(),
        &["--stages=git-floor"],
        &[],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(stdout.contains(FLOOR_HEADER), "{stdout}");
    assert!(stdout.contains("git version 2.43.0 from "), "{stdout}");
    assert_eq!(
        stdout
            .matches("STUB_CARGO: test --release --no-fail-fast --features test-pause")
            .count(),
        1,
        "{stdout}"
    );
    assert!(
        stdout
            .trim_end()
            .ends_with("All checks passed (stages: git-floor)."),
        "{stdout}"
    );
}

#[test]
fn a_git_floor_stage_whose_git_is_not_the_floor_runs_nothing() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let (_scripts, ci_local) = ci_local_beside_a_stub_floor_script();
    let out = run_script(
        &ci_local,
        fixture.path(),
        stub.path(),
        &["--stages=git-floor"],
        &[("CI_LOCAL_TEST_FLOOR_GIT", "2.53.0")],
    );
    assert!(!out.status.success(), "{}", stdout_of(&out));
    assert!(
        !stdout_of(&out).contains("STUB_CARGO:"),
        "{}",
        stdout_of(&out)
    );
    assert!(
        stderr_of(&out).contains("PATH resolves git version 2.53.0, not git 2.43.0"),
        "{}",
        stderr_of(&out)
    );
}

/// CI runs the git-floor stage: the release it tests is the one the stage
/// derives, never a second copy in the workflow.
#[test]
fn ci_runs_the_git_floor_stage() {
    let workflow =
        std::fs::read_to_string(repo_root().join(".github/workflows/ci-checks.yml")).unwrap();
    assert!(
        workflow.contains("run: ./scripts/ci-local.sh --stages=git-floor"),
        "ci-checks.yml runs no git-floor stage"
    );
}

/// The stage headers a run printed, in order. Two stages can run the same
/// cargo argv, so a header, not an invocation, says which stage ran.
fn header_lines(out: &Output) -> Vec<String> {
    stdout_of(out)
        .lines()
        .filter(|l| l.starts_with("==> "))
        .map(str::to_owned)
        .collect()
}

/// The stages a subset run's terminal line says it ran.
fn stages_named_by_terminal_line(out: &Output) -> Vec<String> {
    let stdout = stdout_of(out);
    let last = stdout.trim_end().lines().last().unwrap_or("").to_owned();
    let list = last
        .split_once("stages: ")
        .and_then(|(_, rest)| rest.strip_suffix(")."))
        .unwrap_or_else(|| panic!("terminal line names no stages: {last:?}"));
    list.split(',').map(str::to_owned).collect()
}

/// The default stages, in order, as the script's usage line spells them.
fn default_stages_from_usage(cwd: &Path, stub_bin: &Path) -> Vec<String> {
    let out = run_ci_local(cwd, stub_bin, &["--no-such-flag"], &[]);
    let stderr = stderr_of(&out);
    let list = stderr
        .lines()
        .find_map(|l| l.strip_prefix("Usage: "))
        .and_then(|l| l.split_once("--stages="))
        .and_then(|(_, rest)| rest.split_once(']'))
        .map(|(list, _)| list)
        .unwrap_or_else(|| panic!("no usage line naming --stages:\n{stderr}"));
    list.split(',').map(str::to_owned).collect()
}

fn is_subsequence(part: &[String], whole: &[String]) -> bool {
    let mut rest = whole.iter();
    part.iter().all(|p| rest.any(|w| w == p))
}

/// Seat and landing together are the full gate: every stage header of a
/// no-argument run prints in exactly one of them, each in the default run's
/// order, and their terminal lines name disjoint stages that make up the
/// default list. The opt-in wine stage is in neither.
#[test]
fn seat_and_landing_tiers_partition_the_default_stages() {
    let stub = stub_bin_dir();
    let (_scripts, ci_local) = ci_local_beside_a_stub_wine_script();
    let run = |args: &[&str]| {
        let fixture = fixture_repo();
        let out = run_script(
            &ci_local,
            fixture.path(),
            stub.path(),
            args,
            &[("CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED", "1")],
        );
        assert!(out.status.success(), "{args:?}: {}", stderr_of(&out));
        assert!(
            !stdout_of(&out).contains("STUB_WINDOWS_WINE"),
            "{args:?} ran the opt-in wine stage"
        );
        out
    };
    let full = run(&[]);
    let seat = run(&["--tier=seat"]);
    let landing = run(&["--tier=landing"]);

    let cargo_runs = |out: &Output| stdout_of(out).matches("STUB_CARGO:").count();
    assert_eq!(
        cargo_runs(&seat) + cargo_runs(&landing),
        cargo_runs(&full),
        "seat and landing together do not make one full gate's cargo invocations"
    );
    let (full_runs, seat_runs, landing_runs) = (
        header_lines(&full),
        header_lines(&seat),
        header_lines(&landing),
    );
    assert!(!seat_runs.is_empty() && !landing_runs.is_empty());
    assert_eq!(
        seat_runs.len() + landing_runs.len(),
        full_runs.len(),
        "seat {seat_runs:?} and landing {landing_runs:?} together are not one full gate {full_runs:?}"
    );
    for part in [&seat_runs, &landing_runs] {
        assert!(
            is_subsequence(part, &full_runs),
            "{part:?} is not in the full gate's order {full_runs:?}"
        );
    }
    for invocation in &full_runs {
        let in_seat = seat_runs.contains(invocation);
        let in_landing = landing_runs.contains(invocation);
        assert!(
            in_seat != in_landing,
            "{invocation:?} printed in seat: {in_seat}, in landing: {in_landing}; it belongs to exactly one"
        );
    }

    let fixture = fixture_repo();
    let defaults = default_stages_from_usage(fixture.path(), stub.path());
    let (seat_stages, landing_stages) = (
        stages_named_by_terminal_line(&seat),
        stages_named_by_terminal_line(&landing),
    );
    let mut merged: Vec<String> = seat_stages.iter().chain(&landing_stages).cloned().collect();
    merged.sort_by_key(|s| defaults.iter().position(|d| d == s));
    assert_eq!(
        merged, defaults,
        "seat {seat_stages:?} and landing {landing_stages:?} do not partition the default stages"
    );
    for part in [&seat_stages, &landing_stages] {
        assert!(is_subsequence(part, &defaults), "{part:?} out of order");
    }
}

#[test]
fn each_tier_names_itself_and_its_stages_on_the_terminal_line() {
    let stub = stub_bin_dir();
    for (tier, line) in [
        (
            "seat",
            "All checks passed (tier: seat; stages: fmt,clippy,model-build,doc,drift,test,no-test-pause).",
        ),
        (
            "landing",
            "All checks passed (tier: landing; stages: windows,apple,test-ambient-autocrlf).",
        ),
        (
            "release",
            "All checks passed (tier: release; stages: fmt,clippy,model-build,doc,drift,windows,apple,test,test-ambient-autocrlf,no-test-pause,kill-matrix,tool-matrix,git-floor,model-check,book).",
        ),
    ] {
        let fixture = fixture_repo();
        let (_scripts, ci_local) = ci_local_beside_a_stub_floor_script();
        let out = run_script(
            &ci_local,
            fixture.path(),
            stub.path(),
            &[&format!("--tier={tier}")],
            &[("CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED", "1")],
        );
        assert!(out.status.success(), "{}", stderr_of(&out));
        let stdout = stdout_of(&out);
        assert_eq!(stdout.trim_end().lines().last().unwrap_or(""), line, "{stdout}");
    }
}

#[test]
fn unknown_tier_is_refused_naming_the_valid_tiers() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    for arg in ["--tier=bogus", "--tier="] {
        let out = run_ci_local(fixture.path(), stub.path(), &[arg], &[]);
        assert!(!out.status.success(), "{arg} should be refused");
        let tier = arg.trim_start_matches("--tier=");
        assert!(
            stderr_of(&out).contains(&format!(
                "unknown tier: {tier} (valid: fixup,inner,seat,landing,release)"
            )),
            "{}",
            stderr_of(&out)
        );
        assert!(
            !stdout_of(&out).contains("STUB_CARGO:"),
            "{}",
            stdout_of(&out)
        );
    }
}

/// Two selectors are refused whichever comes first, naming both, with the
/// usage that documents each spelling; a repeated one is refused the same
/// way rather than the last silently winning.
#[test]
fn tier_and_stages_together_are_refused_naming_both() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    for args in [
        ["--tier=seat", "--stages=fmt"],
        ["--stages=fmt", "--tier=landing"],
        ["--tier=seat", "--tier=landing"],
        ["--stages=fmt", "--stages=drift"],
    ] {
        let out = run_ci_local(fixture.path(), stub.path(), &args, &[]);
        assert!(!out.status.success(), "{args:?} should be refused");
        let stderr = stderr_of(&out);
        assert!(
            stderr.contains(&format!(
                "conflicting stage selectors: {} and {}",
                args[0], args[1]
            )),
            "{stderr}"
        );
        assert!(
            stderr.contains("Usage: ")
                && stderr.contains("--tier=fixup|inner|seat|landing|release | --stages="),
            "{stderr}"
        );
        assert!(
            !stdout_of(&out).contains("STUB_CARGO:"),
            "{}",
            stdout_of(&out)
        );
    }
}

const STUB_CARGO_RECORDING_THREADS: &str = "#!/bin/sh\n\
printf '%s\\t%s\\n' \"$*\" \"${RUST_TEST_THREADS:-unset}\" >> \"$CI_LOCAL_TEST_THREADS_LOG\"\n\
exit 0\n";

/// The `RUST_TEST_THREADS` each `cargo test` the script runs was handed, on a
/// host reporting `cores` online, with `caller` as the caller's own setting.
fn test_threads_handed(cores: &str, caller: Option<&str>) -> Vec<String> {
    let fixture = common::tempdir().expect("tempdir");
    let stub = stub_bin_dir();
    common::write_executable(&stub.path().join("cargo"), STUB_CARGO_RECORDING_THREADS);
    common::write_executable(
        &stub.path().join("getconf"),
        format!("#!/bin/sh\necho {cores}\n"),
    );
    let log_dir = common::tempdir().expect("tempdir");
    let log = log_dir.path().join("seen");
    let mut env = vec![("CI_LOCAL_TEST_THREADS_LOG", log.to_str().unwrap())];
    if let Some(threads) = caller {
        env.push(("RUST_TEST_THREADS", threads));
    }
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=test,test-ambient-autocrlf,no-test-pause"],
        &env,
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let seen: Vec<String> = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .filter(|line| line.starts_with("test "))
        .map(|line| line.split('\t').nth(1).unwrap().to_owned())
        .collect();
    assert_eq!(
        seen.len(),
        3,
        "every test stage ran cargo test once: {seen:?}"
    );
    seen
}

#[test]
fn the_test_stages_run_on_half_the_cores_and_never_fewer_than_four() {
    for (cores, threads) in [
        ("32", "16"),
        ("10", "5"),
        ("6", "4"),
        ("4", "4"),
        ("2", "2"),
    ] {
        assert_eq!(
            test_threads_handed(cores, None),
            vec![threads; 3],
            "on {cores} cores"
        );
    }
}

#[test]
fn a_callers_test_thread_count_is_the_one_the_test_stages_use() {
    assert_eq!(test_threads_handed("32", Some("3")), vec!["3"; 3]);
}

const KILL_MATRIX_HEADER: &str = "--test kill_matrix (every cell)";

/// The cells cost a quarter of an hour, so no default run and no tier but
/// release reaches them; the stage names itself when asked for.
#[test]
fn only_the_named_stage_and_the_release_tier_run_the_kill_matrix() {
    let stub = stub_bin_dir();
    for (args, runs) in [
        (&[][..], false),
        (&["--tier=seat"][..], false),
        (&["--tier=landing"][..], false),
        (&["--tier=release"][..], true),
        (&["--stages=kill-matrix"][..], true),
    ] {
        let fixture = fixture_repo();
        let (_scripts, ci_local) = ci_local_beside_a_stub_floor_script();
        let out = run_script(
            &ci_local,
            fixture.path(),
            stub.path(),
            args,
            &[("CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED", "1")],
        );
        assert!(out.status.success(), "{args:?}: {}", stderr_of(&out));
        assert_eq!(
            stdout_of(&out).contains(KILL_MATRIX_HEADER),
            runs,
            "{args:?}:\n{}",
            stdout_of(&out)
        );
    }
}

/// The book needs mdbook, which the suite does not, so only the release
/// tier and the named stage build it, and the stage runs the book tests the
/// suite leaves ignored.
#[test]
fn only_the_named_stage_and_the_release_tier_build_the_book() {
    let stub = stub_bin_dir();
    for (args, runs) in [
        (&[][..], false),
        (&["--tier=seat"][..], false),
        (&["--tier=landing"][..], false),
        (&["--tier=release"][..], true),
        (&["--stages=book"][..], true),
    ] {
        let fixture = fixture_repo();
        let (_scripts, ci_local) = ci_local_beside_a_stub_floor_script();
        let out = run_script(
            &ci_local,
            fixture.path(),
            stub.path(),
            args,
            &[("CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED", "1")],
        );
        assert!(out.status.success(), "{args:?}: {}", stderr_of(&out));
        assert_eq!(
            stdout_of(&out).contains("==> book:"),
            runs,
            "{args:?}:\n{}",
            stdout_of(&out)
        );
    }
    let script = std::fs::read_to_string(ci_local_sh()).unwrap();
    let stage = script
        .split("if run_stage book; then")
        .nth(1)
        .and_then(|rest| rest.split("\nfi\n").next())
        .expect("ci-local.sh has a book stage");
    assert!(
        stage.contains("--test source -- book_build_test:: --ignored"),
        "{stage}"
    );
}

/// The cells run only where the script says so, in the one stage built for
/// them.
#[test]
fn the_kill_matrix_stage_alone_turns_the_cells_on() {
    let script = std::fs::read_to_string(ci_local_sh()).unwrap();
    assert_eq!(
        script.matches("RWV_KILL_MATRIX=run").count(),
        2,
        "one comment, one use"
    );
    let stage = script
        .split("if run_stage kill-matrix; then")
        .nth(1)
        .and_then(|rest| rest.split("\nfi\n").next())
        .expect("a kill-matrix stage");
    assert!(
        stage.contains("env RWV_KILL_MATRIX=run cargo test"),
        "{stage}"
    );
}

const TOOL_MATRIX_HEADER: &str = "--test tool_matrix (every row)";

/// The rows need every ecosystem tool installed, so no default run and no
/// tier but release reaches them; the stage names itself when asked for.
#[test]
fn only_the_named_stage_and_the_release_tier_run_the_tool_matrix() {
    let stub = stub_bin_dir();
    for (args, runs) in [
        (&[][..], false),
        (&["--tier=seat"][..], false),
        (&["--tier=landing"][..], false),
        (&["--tier=inner"][..], false),
        (&["--tier=release"][..], true),
        (&["--stages=tool-matrix"][..], true),
    ] {
        let fixture = fixture_repo();
        let (_scripts, ci_local) = ci_local_beside_a_stub_floor_script();
        let out = run_script(
            &ci_local,
            fixture.path(),
            stub.path(),
            args,
            &[("CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED", "1")],
        );
        assert!(out.status.success(), "{args:?}: {}", stderr_of(&out));
        assert_eq!(
            stdout_of(&out).contains(TOOL_MATRIX_HEADER),
            runs,
            "{args:?}:\n{}",
            stdout_of(&out)
        );
    }
}

/// The rows run only where the script says so, in the one stage built for
/// them.
#[test]
fn the_tool_matrix_stage_alone_turns_the_rows_on() {
    let script = std::fs::read_to_string(ci_local_sh()).unwrap();
    assert_eq!(
        script.matches("RWV_TOOL_MATRIX=run").count(),
        2,
        "one comment, one use"
    );
    let stage = script
        .split("if run_stage tool-matrix; then")
        .nth(1)
        .and_then(|rest| rest.split("\nfi\n").next())
        .expect("a tool-matrix stage");
    assert!(
        stage.contains("env RWV_TOOL_MATRIX=run cargo test"),
        "{stage}"
    );
}

const MODEL_CHECK_HEADER: &str = "==> model-check: each line of rwv-model's release set";

const CAPPED_SCOPE: &str = "STUB_SYSTEMD_RUN: --user --scope -q -p MemoryMax=8G -p MemorySwapMax=0 timeout --kill-after=30 ";

/// An exhaustive run of the model costs minutes and gigabytes, so no default
/// run and no tier but release reaches it.
#[test]
fn only_the_named_stage_and_the_release_tier_run_the_model_check() {
    let stub = stub_bin_dir();
    for (args, runs) in [
        (&[][..], false),
        (&["--tier=seat"][..], false),
        (&["--tier=landing"][..], false),
        (&["--tier=release"][..], true),
        (&["--stages=model-check"][..], true),
    ] {
        let fixture = fixture_repo();
        let (_scripts, ci_local) = ci_local_beside_a_stub_floor_script();
        let out = run_script(
            &ci_local,
            fixture.path(),
            stub.path(),
            args,
            &[("CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED", "1")],
        );
        assert!(out.status.success(), "{args:?}: {}", stderr_of(&out));
        assert_eq!(
            stdout_of(&out).contains(MODEL_CHECK_HEADER),
            runs,
            "{args:?}:\n{}",
            stdout_of(&out)
        );
    }
}

/// The checker and the model's own tests run only inside a scope capped at
/// 8G with no swap and under a timeout; the cargo runs outside it build and
/// lint.
#[test]
fn the_model_check_stage_runs_the_model_only_inside_a_capped_scope() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(fixture.path(), stub.path(), &["--stages=model-check"], &[]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    let outside: Vec<&str> = stdout
        .lines()
        .filter_map(|l| l.strip_prefix("STUB_CARGO: "))
        .collect();
    assert_eq!(
        outside,
        [
            "build --release --locked --manifest-path model/Cargo.toml --all-targets",
            "clippy --release --locked --manifest-path model/Cargo.toml --all-targets -- -D warnings",
        ],
        "{stdout}"
    );
    let capped: Vec<&str> = stdout
        .lines()
        .filter_map(|l| l.strip_prefix(CAPPED_SCOPE))
        .collect();
    assert_eq!(
        capped,
        ["3600 cargo test --release --locked --manifest-path model/Cargo.toml"],
        "{stdout}"
    );
    let model = fixture
        .path()
        .join("target/model-check/release/examples/rwv-model");
    let logs = fixture.path().join("target/model-check/release-lines");
    let listed = std::fs::read_to_string(logs.join("lines")).expect("the listed lines");
    assert_eq!(
        listed,
        format!("{CAPPED_SCOPE}3600 {} lines release\n", model.display())
    );
    let ran = std::fs::read_to_string(logs.join("1.log")).expect("the first line's log");
    assert!(
        ran.starts_with(&format!("{CAPPED_SCOPE}3600 {} ", model.display())),
        "{ran}"
    );
    assert!(
        stdout
            .trim_end()
            .ends_with("All checks passed (stages: model-check)."),
        "{stdout}"
    );
}

#[test]
fn a_red_model_check_fails_the_run() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=model-check"],
        &[("CI_LOCAL_TEST_MODEL_EXIT", "1")],
    );
    assert!(!out.status.success(), "{}", stdout_of(&out));
    assert!(
        !stdout_of(&out).contains("All checks passed"),
        "{}",
        stdout_of(&out)
    );
}

/// Where no systemd-run is found the stage refuses: it neither runs the
/// model uncapped nor skips with the run still green.
#[test]
fn the_model_check_stage_refuses_where_systemd_run_is_absent() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let bin = common::tempdir().expect("tempdir");
    for tool in ["bash", "mktemp", "sleep", "cat", "rm", "getconf", "dirname"] {
        let found = Command::new("sh")
            .args(["-c", "command -v \"$1\"", "sh", tool])
            .output()
            .expect("sh runs");
        let real = String::from_utf8_lossy(&found.stdout).trim().to_owned();
        assert!(
            found.status.success() && !real.is_empty(),
            "{tool} is not on PATH"
        );
        std::os::unix::fs::symlink(&real, bin.path().join(tool)).unwrap();
    }
    for stubbed in ["cargo", "rustup"] {
        std::os::unix::fs::symlink(stub.path().join(stubbed), bin.path().join(stubbed)).unwrap();
    }
    let out = Command::new(ci_local_sh())
        .arg("--stages=model-check")
        .current_dir(fixture.path())
        .env_clear()
        .env("PATH", bin.path())
        .env("RWV_GATE_SLOTS", "off")
        .env("TMPDIR", std::env::temp_dir())
        .output()
        .expect("ci-local.sh runs");
    assert!(!out.status.success(), "{}", stdout_of(&out));
    assert!(
        stderr_of(&out).contains("model-check: systemd-run is not on PATH"),
        "{}",
        stderr_of(&out)
    );
    assert!(
        !stdout_of(&out).contains("STUB_CARGO"),
        "{}",
        stdout_of(&out)
    );
    assert!(
        !stdout_of(&out).contains("All checks passed"),
        "{}",
        stdout_of(&out)
    );
}

fn process_is_alive(pid: &str) -> bool {
    Command::new("kill")
        .args(["-0", pid])
        .output()
        .expect("kill should run")
        .status
        .success()
}

/// A stage that never returns is cut off at the bound: the script names the
/// stage that was running, exits with its own status, and leaves nothing of
/// the run alive.
#[test]
fn a_hung_stage_is_cut_off_at_the_bound_and_nothing_survives() {
    let stub = common::tempdir().expect("tempdir");
    let pids = stub.path().join("pids");
    common::write_executable(
        &stub.path().join("cargo"),
        format!(
            "#!/bin/sh\nsleep 600 &\nprintf '%s %s\\n' \"$$\" \"$!\" > '{}'\nwait\n",
            pids.display()
        ),
    );
    common::write_executable(&stub.path().join("rustup"), STUB_RUSTUP);
    let fixture = fixture_repo();
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=fmt"],
        &[("RWV_GATE_TIMEOUT_SECS", "2")],
    );
    assert_eq!(out.status.code(), Some(124), "{}", stderr_of(&out));
    let err = stderr_of(&out);
    assert!(
        err.contains("RWV_GATE_TIMEOUT_SECS=2 reached while running: cargo fmt --all -- --check"),
        "{err}"
    );
    let recorded = std::fs::read_to_string(&pids).expect("the stub ran");
    for pid in recorded.split_whitespace() {
        assert!(!process_is_alive(pid), "pid {pid} survived the cut-off");
    }
}

#[test]
fn a_bound_that_is_not_a_positive_whole_number_is_refused() {
    let stub = stub_bin_dir();
    let fixture = fixture_repo();
    for bound in ["0", "-3", "soon", "1.5"] {
        let out = run_ci_local(
            fixture.path(),
            stub.path(),
            &["--stages=fmt"],
            &[("RWV_GATE_TIMEOUT_SECS", bound)],
        );
        assert_eq!(out.status.code(), Some(1), "{bound:?}");
        assert!(
            stderr_of(&out).contains("RWV_GATE_TIMEOUT_SECS must be a positive whole number"),
            "{bound:?}: {}",
            stderr_of(&out)
        );
    }
}

/// What a stub cargo reports of the suite under `--test-shard`: the targets it
/// says it built, each executable listing its own tests, and the doctests.
struct ShardedSuite {
    dir: tempfile::TempDir,
    targets: Vec<(&'static str, &'static str, Vec<String>)>,
}

const ARTIFACT_MESSAGE_FLAG: &str = "--message-format=json";

fn sharded_suite() -> ShardedSuite {
    let names = |prefix: &str, n: usize| -> Vec<String> {
        (0..n).map(|i| format!("{prefix}::case_{i}")).collect()
    };
    let targets = vec![
        ("lib", "repoweave", names("unit", 31)),
        ("bin", "rwv", names("main", 5)),
        ("test", "scenario", names("scenario_harness_test", 53)),
        ("test", "docs", names("docs_test", 22)),
        ("test", "only_one", names("lonely", 1)),
        (
            "test",
            "big",
            (0..400)
                .map(|i| format!("big::a_test_named_at_length_{i:04}_so_that_the_names_are_long"))
                .collect(),
        ),
        ("example", "generate-explain", names("gen", 7)),
    ];
    let dir = common::tempdir().expect("tempdir");
    let root = dir.path();
    std::fs::create_dir_all(root.join("exe")).unwrap();
    std::fs::create_dir_all(root.join("bin")).unwrap();
    let mut messages = String::new();
    for (kind, name, tests) in &targets {
        let listing: String = tests.iter().map(|t| format!("{t}: test\n")).collect();
        let list_file = root.join(format!("{name}.list"));
        std::fs::write(&list_file, listing).unwrap();
        let exe = root.join("exe").join(name);
        common::write_executable(&exe, format!("#!/bin/sh\ncat '{}'\n", list_file.display()));
        messages.push_str(&format!(
            "{}\n",
            serde_json::json!({
                "reason": "compiler-artifact",
                "target": {"kind": [kind], "name": name},
                "profile": {"test": true},
                "executable": exe,
            })
        ));
    }
    messages.push_str(&format!(
        "{}\n{}\n",
        serde_json::json!({
            "reason": "compiler-artifact",
            "target": {"kind": ["bin"], "name": "built-not-tested"},
            "profile": {"test": false},
            "executable": root.join("exe/built-not-tested"),
        }),
        serde_json::json!({
            "reason": "compiler-artifact",
            "target": {"kind": ["lib"], "name": "no-executable"},
            "profile": {"test": true},
            "executable": null,
        }),
    ));
    std::fs::write(root.join("messages.json"), messages).unwrap();
    std::fs::write(
        root.join("doctests"),
        "src/a.rs - a (line 1): test\nsrc/b.rs - b (line 9): test\n",
    )
    .unwrap();
    common::write_executable(
        &root.join("bin/cargo"),
        format!(
            "#!/bin/sh\n\
             printf 'STUB_CARGO: %s\\n' \"$*\" >> '{0}/calls'\n\
             case \" $* \" in\n\
             *\" {ARTIFACT_MESSAGE_FLAG} \"*) cat '{0}/messages.json' ;;\n\
             *\" --doc \"*\" --list \"*) cat '{0}/doctests' ;;\n\
             esac\n\
             exit 0\n",
            root.display()
        ),
    );
    common::write_executable(&root.join("bin/rustup"), STUB_RUSTUP);
    ShardedSuite { dir, targets }
}

/// Every `cargo test <target> -- --exact <names>` a shard's run logged, as
/// (target selector, test name) pairs, and how many whole `--doc` runs.
fn shard_selections(suite: &ShardedSuite) -> (Vec<(String, String)>, usize) {
    let calls = std::fs::read_to_string(suite.dir.path().join("calls")).unwrap_or_default();
    let stdout = calls.as_str();
    let mut picked = Vec::new();
    let mut doc_runs = 0;
    for line in stdout
        .lines()
        .filter_map(|l| l.strip_prefix("STUB_CARGO: "))
    {
        if line.contains(ARTIFACT_MESSAGE_FLAG) || line.contains(" --list ") {
            continue;
        }
        if line.ends_with(" --doc") {
            doc_runs += 1;
            continue;
        }
        let Some((before, names)) = line.split_once(" -- --exact ") else {
            continue;
        };
        assert!(
            !names.trim().is_empty(),
            "an empty filter runs everything: {line}"
        );
        assert!(
            line.len() < 16_000,
            "a command line Windows would refuse: {} bytes",
            line.len()
        );
        let tokens: Vec<&str> = before.split_whitespace().collect();
        let at = tokens
            .iter()
            .rposition(|t| ["--lib", "--bin", "--test", "--example"].contains(t))
            .unwrap();
        let selector = tokens[at..].join(" ");
        for name in names.split_whitespace() {
            picked.push((selector.clone(), name.to_owned()));
        }
    }
    (picked, doc_runs)
}

fn run_shard(suite: &ShardedSuite, shard: &str, extra: &[&str]) -> Output {
    let _ = std::fs::remove_file(suite.dir.path().join("calls"));
    let fixture = fixture_repo();
    let mut args = vec![format!("--test-shard={shard}")];
    args.extend(extra.iter().map(|a| (*a).to_owned()));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run_ci_local(fixture.path(), &suite.dir.path().join("bin"), &args, &[])
}

#[test]
fn the_shards_partition_every_test_of_every_target_cargo_lists() {
    if common::skip_without_tool("jq") {
        return;
    }
    let suite = sharded_suite();
    let mut all: Vec<(String, String)> = Vec::new();
    for (kind, name, tests) in &suite.targets {
        let selector = match *kind {
            "lib" => "--lib".to_owned(),
            other => format!("--{other} {name}"),
        };
        all.extend(tests.iter().map(|t| (selector.clone(), t.clone())));
    }
    all.sort();
    for count in [1, 2, 3, 5, 8] {
        let mut union = Vec::new();
        let mut doc_runs = 0;
        for index in 1..=count {
            let out = run_shard(&suite, &format!("{index}/{count}"), &["--stages=test"]);
            assert!(out.status.success(), "{index}/{count}: {}", stderr_of(&out));
            let (picked, docs) = shard_selections(&suite);
            union.extend(picked);
            doc_runs += docs;
        }
        union.sort();
        assert_eq!(union, all, "N={count}: every test in exactly one shard");
        assert_eq!(
            doc_runs, 1,
            "N={count}: the doctests run in exactly one shard"
        );
    }
}

#[test]
fn a_target_with_no_test_in_a_shard_is_not_run_there() {
    if common::skip_without_tool("jq") {
        return;
    }
    let suite = sharded_suite();
    let mut runs_of_the_lonely_target = 0;
    for index in 1..=5 {
        let out = run_shard(&suite, &format!("{index}/5"), &["--stages=test"]);
        assert!(out.status.success(), "{}", stderr_of(&out));
        let calls = std::fs::read_to_string(suite.dir.path().join("calls")).unwrap();
        runs_of_the_lonely_target += calls
            .lines()
            .filter(|l| l.starts_with("STUB_CARGO: test") && l.contains("--test only_one"))
            .count();
    }
    assert_eq!(runs_of_the_lonely_target, 1);
}

#[test]
fn a_shard_that_is_not_k_of_n_is_refused_before_anything_runs() {
    let suite = sharded_suite();
    for bad in [
        "0/3", "4/3", "1/0", "x", "2", "1/2/3", "-1/3", "01/3", "1/", "/3", "a/b",
    ] {
        let out = run_shard(&suite, bad, &[]);
        assert_eq!(out.status.code(), Some(1), "{bad:?}");
        assert!(
            stderr_of(&out).contains("a test shard is K/N with whole numbers 1 <= K <= N"),
            "{bad:?}: {}",
            stderr_of(&out)
        );
        assert!(
            !suite.dir.path().join("calls").exists(),
            "{bad:?} ran cargo before refusing"
        );
    }
}

#[test]
fn the_stages_that_are_not_the_suite_run_in_the_first_shard_only() {
    if common::skip_without_tool("jq") {
        return;
    }
    let suite = sharded_suite();
    let first = stdout_of(&run_shard(&suite, "1/3", &[]));
    let second = stdout_of(&run_shard(&suite, "2/3", &[]));
    for stage in [
        "==> cargo fmt --all -- --check",
        "==> cargo clippy --all-targets -- -D warnings",
    ] {
        assert!(first.contains(stage), "shard 1 runs {stage:?}: {first}");
        assert!(!second.contains(stage), "shard 2 runs {stage:?}: {second}");
    }
    for stdout in [&first, &second] {
        assert!(stdout.contains("(shard "), "{stdout}");
        assert!(
            stdout.contains(AMBIENT_AUTOCRLF_HEADER.trim_end_matches(')')),
            "{stdout}"
        );
    }
    assert!(
        !stdout_of(&run_shard(&suite, "1/3", &[])).contains("\nAll checks passed.\n"),
        "a shard is never the full gate's terminal line"
    );
}

#[test]
fn the_names_of_a_large_target_are_passed_in_several_invocations_that_each_fit() {
    if common::skip_without_tool("jq") {
        return;
    }
    let suite = sharded_suite();
    let out = run_shard(&suite, "1/1", &["--stages=test"]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let calls = std::fs::read_to_string(suite.dir.path().join("calls")).unwrap();
    let invocations = calls.lines().filter(|l| l.contains("--test big ")).count();
    assert!(
        invocations > 1,
        "400 long names fit one command line:\n{calls}"
    );
}

#[test]
fn only_test_shards_one_target_and_leaves_the_rest_and_the_doctests() {
    if common::skip_without_tool("jq") {
        return;
    }
    let suite = sharded_suite();
    let helper = repo_root().join("scripts/test-shard.sh");
    let path = format!(
        "{}:{}",
        suite.dir.path().join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut seen = Vec::new();
    for index in 1..=3 {
        let _ = std::fs::remove_file(suite.dir.path().join("calls"));
        let out = Command::new(&helper)
            .args([
                "--only-test",
                "scenario",
                &format!("{index}/3"),
                "--no-fail-fast",
            ])
            .env("PATH", &path)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", stderr_of(&out));
        let (picked, doc_runs) = shard_selections(&suite);
        assert_eq!(doc_runs, 0);
        assert!(
            picked
                .iter()
                .all(|(selector, _)| selector == "--test scenario"),
            "{picked:?}"
        );
        seen.extend(picked);
    }
    seen.sort();
    seen.dedup();
    assert_eq!(
        seen.len(),
        53,
        "every scenario test, once across the shards"
    );
    let out = Command::new(&helper)
        .args(["--only-test", "no_such_target", "1/3"])
        .env("PATH", &path)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr_of(&out).contains("lists no test target named no_such_target"));
}

/// A `cargo` that records which gate ran it and does not return while that
/// gate's hold file stands.
const HOLDING_CARGO: &str = "#!/bin/sh\n\
printf '%s\\n' \"$GATE_NAME\" >> \"$GATE_ORDER_FILE\"\n\
while [ -e \"$GATE_HOLD_DIR/$GATE_NAME\" ]; do sleep 0.1; done\n\
exit 0\n";

/// A spawned gate that does not outlive the test that spawned it, whichever
/// way the test ends: it is told to stop, which ends its whole process group.
struct Gate(std::process::Child);

impl std::ops::Deref for Gate {
    type Target = std::process::Child;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Gate {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = Command::new("kill")
                .args(["-TERM", &self.0.id().to_string()])
                .status();
            let _ = self.0.wait();
        }
    }
}

fn started_gates(order: &Path) -> Vec<String> {
    std::fs::read_to_string(order)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..600 {
        if done() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("timed out waiting for {what}");
}

/// With one slot, a second gate waits for the first however long it holds the
/// slot and says it is queued, and of two waiting gates the one in the
/// landing lane takes the slot first, though the seat-lane gate asked first.
#[test]
fn gates_over_the_slot_limit_queue_and_a_landing_gate_jumps_the_queue() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    common::write_executable(&stub.path().join("cargo"), HOLDING_CARGO);
    let work = common::tempdir().unwrap();
    let hold = work.path().join("hold");
    std::fs::create_dir(&hold).unwrap();
    let order = work.path().join("order");
    let slots = work.path().join("slots");
    let real_path = std::env::var("PATH").unwrap_or_default();

    let start = |name: &str, lane: &str| {
        std::fs::write(hold.join(name), "").unwrap();
        let log = std::fs::File::create(work.path().join(format!("{name}.log"))).unwrap();
        let mut cmd = Command::new(ci_local_sh());
        cmd.args(["--stages=test"])
            .current_dir(fixture.path())
            .env("PATH", format!("{}:{real_path}", stub.path().display()))
            .env("RWV_GATE_SLOTS", "1")
            .env("RWV_GATE_SLOT_DIR", &slots)
            .env("RWV_GATE_LANE", lane)
            .env("GATE_NAME", name)
            .env("GATE_ORDER_FILE", &order)
            .env("GATE_HOLD_DIR", &hold)
            .env_remove("RWV_GATE_SLOT_HELD")
            .env_remove("RUST_TEST_THREADS")
            .stdout(log.try_clone().unwrap())
            .stderr(log);
        Gate(cmd.spawn().unwrap())
    };
    let log_of = |name: &str| {
        std::fs::read_to_string(work.path().join(format!("{name}.log"))).unwrap_or_default()
    };

    let mut first = start("first", "seat");
    wait_for("the first gate to run its suite", || {
        started_gates(&order) == ["first"]
    });
    let mut seat = start("seat", "seat");
    wait_for("the seat-lane gate to queue", || {
        log_of("seat").contains("queued for a gate slot before test")
    });
    let mut landing = start("landing", "landing");
    wait_for("the landing-lane gate to queue", || {
        log_of("landing").contains("queued for a gate slot before test")
    });
    assert_eq!(
        started_gates(&order),
        ["first"],
        "a gate over the limit ran"
    );
    assert!(
        log_of("seat").contains("held by:\n    0: pid "),
        "{}",
        log_of("seat")
    );

    std::fs::remove_file(hold.join("first")).unwrap();
    wait_for("the next gate to run", || started_gates(&order).len() == 2);
    assert_eq!(started_gates(&order), ["first", "landing"]);
    assert_eq!(seat.try_wait().unwrap().map(|s| s.code()), None);

    std::fs::remove_file(hold.join("landing")).unwrap();
    wait_for("the last gate to run", || started_gates(&order).len() == 3);
    std::fs::remove_file(hold.join("seat")).unwrap();
    for gate in [&mut first, &mut landing, &mut seat] {
        assert!(gate.wait().unwrap().success());
    }
    assert_eq!(started_gates(&order), ["first", "landing", "seat"]);
}

/// A red fmt, clippy, doc or drift is reported before the suite runs: the
/// lint stages come first, so a red among them ends the gate before any
/// `cargo test`.
#[test]
fn a_red_lint_stage_ends_the_gate_before_the_suite_runs() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    common::write_executable(
        &stub.path().join("cargo"),
        "#!/bin/sh\nprintf 'STUB_CARGO: %s\\n' \"$*\"\ncase \"$1\" in fmt) exit 1;; esac\nexit 0\n",
    );
    let out = run_ci_local(fixture.path(), stub.path(), &[], &[]);
    assert!(!out.status.success(), "{}", stdout_of(&out));
    let stdout = stdout_of(&out);
    assert!(
        stdout.contains("STUB_CARGO: fmt --all -- --check"),
        "{stdout}"
    );
    assert!(!stdout.contains("STUB_CARGO: test"), "{stdout}");
}

/// Time spent waiting for a slot is not time the run has used: a gate bound
/// shorter than its wait still completes.
#[test]
fn queued_time_does_not_count_against_the_gate_bound() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    common::write_executable(&stub.path().join("cargo"), HOLDING_CARGO);
    let work = common::tempdir().unwrap();
    let hold = work.path().join("hold");
    std::fs::create_dir(&hold).unwrap();
    let order = work.path().join("order");
    let slots = work.path().join("slots");
    let real_path = std::env::var("PATH").unwrap_or_default();
    let start = |name: &str, bound: &str| {
        std::fs::write(hold.join(name), "").unwrap();
        let mut cmd = Command::new(ci_local_sh());
        cmd.args(["--stages=test"])
            .current_dir(fixture.path())
            .env("PATH", format!("{}:{real_path}", stub.path().display()))
            .env("RWV_GATE_SLOTS", "1")
            .env("RWV_GATE_SLOT_DIR", &slots)
            .env("RWV_GATE_LANE", "seat")
            .env("RWV_GATE_TIMEOUT_SECS", bound)
            .env("GATE_NAME", name)
            .env("GATE_ORDER_FILE", &order)
            .env("GATE_HOLD_DIR", &hold)
            .env_remove("RWV_GATE_SLOT_HELD")
            .env_remove("RUST_TEST_THREADS")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        Gate(cmd.spawn().unwrap())
    };
    let mut holder = start("holder", "600");
    wait_for("the holder to run", || started_gates(&order) == ["holder"]);
    let mut waiter = start("waiter", "3");
    std::thread::sleep(std::time::Duration::from_secs(5));
    assert_eq!(waiter.try_wait().unwrap().map(|s| s.code()), None);
    std::fs::remove_file(hold.join("holder")).unwrap();
    wait_for("the waiter to run", || started_gates(&order).len() == 2);
    std::fs::remove_file(hold.join("waiter")).unwrap();
    assert!(holder.wait().unwrap().success());
    assert_eq!(waiter.wait().unwrap().code(), Some(0));
}

/// A slot is released when its holder dies however it dies: a gate killed
/// outright leaves no stale slot for the next to wait on.
#[test]
fn a_slot_is_released_when_its_holder_is_killed() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    common::write_executable(&stub.path().join("cargo"), HOLDING_CARGO);
    let work = common::tempdir().unwrap();
    let hold = work.path().join("hold");
    std::fs::create_dir(&hold).unwrap();
    let order = work.path().join("order");
    let slots = work.path().join("slots");
    let real_path = std::env::var("PATH").unwrap_or_default();
    let start = |name: &str| {
        std::fs::write(hold.join(name), "").unwrap();
        let mut cmd = Command::new(ci_local_sh());
        cmd.args(["--stages=test"])
            .current_dir(fixture.path())
            .env("PATH", format!("{}:{real_path}", stub.path().display()))
            .env("RWV_GATE_SLOTS", "1")
            .env("RWV_GATE_SLOT_DIR", &slots)
            .env("RWV_GATE_LANE", "seat")
            .env("GATE_NAME", name)
            .env("GATE_ORDER_FILE", &order)
            .env("GATE_HOLD_DIR", &hold)
            .env_remove("RWV_GATE_SLOT_HELD")
            .env_remove("RUST_TEST_THREADS")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        Gate(cmd.spawn().unwrap())
    };
    let mut first = start("first");
    wait_for("the first gate to run", || {
        started_gates(&order) == ["first"]
    });
    let held = std::fs::read_to_string(slots.join("slots/0")).unwrap();
    let pid = held
        .split_whitespace()
        .nth(1)
        .unwrap()
        .trim_end_matches(',')
        .to_owned();
    let mut second = start("second");
    std::thread::sleep(std::time::Duration::from_secs(1));
    assert_eq!(started_gates(&order), ["first"]);
    assert!(Command::new("kill")
        .args(["-9", &pid])
        .status()
        .unwrap()
        .success());
    wait_for("the second gate to take the freed slot", || {
        started_gates(&order) == ["first", "second"]
    });
    std::fs::remove_file(hold.join("first")).unwrap();
    std::fs::remove_file(hold.join("second")).unwrap();
    assert!(second.wait().unwrap().success());
    let _ = first.wait();
}

/// `--tier=inner` is the lint stages and the suite without the scenario,
/// kill_matrix and tool_matrix binaries, and its terminal line says so.
#[test]
fn the_inner_tier_runs_the_suite_without_the_slow_binaries() {
    let fixture = fixture_repo();
    for area in ["docs", "sync", "scenario", "kill_matrix", "tool_matrix"] {
        let dir = fixture.path().join("tests").join(area);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rs"), "").unwrap();
    }
    let stub = stub_bin_dir();
    let out = run_ci_local(fixture.path(), stub.path(), &["--tier=inner"], &[]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    let suite = stdout
        .lines()
        .find(|line| line.starts_with("STUB_CARGO: test "))
        .unwrap_or_else(|| panic!("no suite ran:\n{stdout}"));
    assert!(suite.contains("--test docs"), "{suite}");
    assert!(suite.contains("--test sync"), "{suite}");
    assert!(!suite.contains("--test scenario"), "{suite}");
    assert!(!suite.contains("--test kill_matrix"), "{suite}");
    assert!(!suite.contains("--test tool_matrix"), "{suite}");
    assert!(
        stdout.trim_end().ends_with(
            "All checks passed (tier: inner; stages: fmt,clippy,model-build,doc,drift,test-inner)."
        ),
        "{stdout}"
    );
}

/// A binary the inner tier leaves out is one that exists: a stale name in the
/// script's list would silently shrink nothing and mislead whoever reads it.
#[test]
fn every_binary_the_inner_tier_leaves_out_is_a_test_binary() {
    let script = std::fs::read_to_string(ci_local_sh()).unwrap();
    let line = script
        .lines()
        .find(|line| line.starts_with("INNER_EXCLUDED_BINARIES=("))
        .expect("the script lists the binaries the inner tier excludes");
    let names: Vec<&str> = line
        .trim_start_matches("INNER_EXCLUDED_BINARIES=(")
        .trim_end_matches(')')
        .split_whitespace()
        .collect();
    assert!(!names.is_empty());
    for name in names {
        assert!(
            repo_root()
                .join("tests")
                .join(name)
                .join("main.rs")
                .is_file(),
            "{name} is not a test binary"
        );
    }
}

/// `--tier=fixup` runs the lint and drift stages and no suite, names the
/// parent whose suite result it stands on, and refuses to run without one.
#[test]
fn the_fixup_tier_runs_the_lint_stages_alone_and_names_the_parent_it_reuses() {
    let fixture = fixture_repo();
    let parent = common::git_in(fixture.path(), &["rev-parse", "HEAD"]);
    let stub = stub_bin_dir();
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--tier=fixup", &format!("--reuses={parent}")],
        &[],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(!stdout.contains("STUB_CARGO: test"), "{stdout}");
    assert_eq!(
        stdout.trim_end().lines().last().unwrap_or(""),
        format!(
            "All checks passed (tier: fixup; the suite result of {parent} is reused, not rerun; \
             stages: fmt,clippy,model-build,doc,drift)."
        ),
        "{stdout}"
    );

    for args in [
        vec!["--tier=fixup"],
        vec!["--tier=seat", "--reuses=HEAD"],
        vec!["--tier=fixup", "--reuses=no-such-commit"],
    ] {
        let out = run_ci_local(fixture.path(), stub.path(), &args, &[]);
        assert!(!out.status.success(), "{args:?} should be refused");
        assert!(
            !stdout_of(&out).contains("STUB_CARGO:"),
            "{args:?}: {}",
            stdout_of(&out)
        );
    }
}

/// A gate another gate starts never waits for a slot: with every slot held by
/// an outer gate whose suite starts an inner one, an inner gate that queued
/// would wait for the slot its own outer holds. The inner run here has its
/// environment cleared, as a fixture's may be, so nothing but its ancestry
/// says it is nested.
#[test]
fn a_gate_a_gate_starts_does_not_queue_for_a_slot_its_ancestor_holds() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let script = ci_local_sh();
    common::write_executable(
        &stub.path().join("cargo"),
        format!(
            "#!/bin/sh\n\
if [ -n \"$INNER\" ]; then exit 0; fi\n\
: > \"$GATE_HOLD_DIR/$GATE_NAME\"\n\
n=0; while [ \"$(ls \"$GATE_HOLD_DIR\" | wc -l)\" -lt 2 ] && [ $n -lt 300 ]; do sleep 0.1; n=$((n+1)); done\n\
env -i PATH=\"$PATH\" INNER=1 RWV_GATE_SLOTS=2 RWV_GATE_SLOT_DIR=\"$RWV_GATE_SLOT_DIR\" TMPDIR=\"$TMPDIR\" {script} --stages=test >/dev/null 2>&1 || exit 9\n\
exit 0\n",
            script = script.display()
        ),
    );
    let work = common::tempdir().unwrap();
    let hold = work.path().join("hold");
    std::fs::create_dir(&hold).unwrap();
    let slots = work.path().join("slots");
    let real_path = std::env::var("PATH").unwrap_or_default();
    let start = |name: &str| {
        let mut cmd = Command::new(ci_local_sh());
        cmd.args(["--stages=test"])
            .current_dir(fixture.path())
            .env("PATH", format!("{}:{real_path}", stub.path().display()))
            .env("RWV_GATE_SLOTS", "2")
            .env("RWV_GATE_SLOT_DIR", &slots)
            .env("RWV_GATE_LANE", "seat")
            .env("GATE_NAME", name)
            .env("GATE_HOLD_DIR", &hold)
            .env_remove("RWV_GATE_SLOT_HELD")
            .env_remove("RUST_TEST_THREADS")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        Gate(cmd.spawn().unwrap())
    };
    let mut outers = [start("one"), start("two")];
    wait_for("both outer gates to finish, inner gates included", || {
        outers.iter_mut().all(|g| g.try_wait().unwrap().is_some())
    });
    for gate in &mut outers {
        assert!(gate.wait().unwrap().success());
    }
}

/// A gate queued for a slot ends when the process that watches it does: a
/// watcher killed outright leaves no waiter polling for a slot for ever.
#[test]
fn a_queued_gate_ends_when_its_watcher_is_killed() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    common::write_executable(&stub.path().join("cargo"), HOLDING_CARGO);
    let work = common::tempdir().unwrap();
    let hold = work.path().join("hold");
    std::fs::create_dir(&hold).unwrap();
    let order = work.path().join("order");
    let slots = work.path().join("slots");
    let real_path = std::env::var("PATH").unwrap_or_default();
    let start = |name: &str| {
        std::fs::write(hold.join(name), "").unwrap();
        let mut cmd = Command::new(ci_local_sh());
        cmd.args(["--stages=test"])
            .current_dir(fixture.path())
            .env("PATH", format!("{}:{real_path}", stub.path().display()))
            .env("RWV_GATE_SLOTS", "1")
            .env("RWV_GATE_SLOT_DIR", &slots)
            .env("RWV_GATE_LANE", "seat")
            .env("GATE_NAME", name)
            .env("GATE_ORDER_FILE", &order)
            .env("GATE_HOLD_DIR", &hold)
            .env_remove("RWV_GATE_SLOT_HELD")
            .env_remove("RUST_TEST_THREADS")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        Gate(cmd.spawn().unwrap())
    };
    let _holder = start("holder");
    wait_for("the holder to run", || started_gates(&order) == ["holder"]);
    let mut waiter = start("waiter");
    let waiting = slots.join("waiting");
    wait_for("the waiter to queue", || {
        std::fs::read_dir(&waiting).is_ok_and(|mut d| d.next().is_some())
    });
    let queued_pid = std::fs::read_dir(&waiting)
        .unwrap()
        .next()
        .unwrap()
        .map(|entry| {
            std::fs::read_to_string(entry.path())
                .unwrap()
                .trim()
                .to_owned()
        })
        .unwrap();
    assert!(Command::new("kill")
        .args(["-9", &waiter.id().to_string()])
        .status()
        .unwrap()
        .success());
    let _ = waiter.wait();
    wait_for("the queued gate to end with its watcher", || {
        !Command::new("kill")
            .args(["-0", &queued_pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    });
}

/// Where `ps -o ppid=` does not work, as in Git Bash, the ancestry walk ends
/// and the gate carries on as an unrelated gate would: it queues behind a held
/// slot, it does not fail.
#[test]
fn a_ps_that_cannot_print_a_parent_does_not_fail_a_gate() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    common::write_executable(&stub.path().join("cargo"), HOLDING_CARGO);
    // Not `exit 1`: that exact body is the needle hook_fixture_portability_test
    // keys its refusing-git-hook corpus on, and this is a failing `ps`, not a
    // git hook.
    common::write_executable(&stub.path().join("ps"), "#!/bin/sh\nexit 3\n");
    let work = common::tempdir().unwrap();
    let hold = work.path().join("hold");
    std::fs::create_dir(&hold).unwrap();
    let order = work.path().join("order");
    let slots = work.path().join("slots");
    let real_path = std::env::var("PATH").unwrap_or_default();
    let start = |name: &str| {
        std::fs::write(hold.join(name), "").unwrap();
        let mut cmd = Command::new(ci_local_sh());
        cmd.args(["--stages=test"])
            .current_dir(fixture.path())
            .env("PATH", format!("{}:{real_path}", stub.path().display()))
            .env("RWV_GATE_SLOTS", "1")
            .env("RWV_GATE_SLOT_DIR", &slots)
            .env("RWV_GATE_LANE", "seat")
            .env("GATE_NAME", name)
            .env("GATE_ORDER_FILE", &order)
            .env("GATE_HOLD_DIR", &hold)
            .env_remove("RWV_GATE_SLOT_HELD")
            .env_remove("RUST_TEST_THREADS")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        Gate(cmd.spawn().unwrap())
    };
    let mut holder = start("holder");
    wait_for("the holder to run", || started_gates(&order) == ["holder"]);
    let mut waiter = start("waiter");
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert_eq!(waiter.try_wait().unwrap().map(|s| s.code()), None);
    std::fs::remove_file(hold.join("holder")).unwrap();
    wait_for("the waiter to run", || started_gates(&order).len() == 2);
    std::fs::remove_file(hold.join("waiter")).unwrap();
    assert!(holder.wait().unwrap().success());
    assert!(waiter.wait().unwrap().success());
}

const UNQUEUED_ROLE: &str = "RWV_TEST_UNQUEUED_FIXTURE_ROLE";

/// A gate a test spawns never queues for the host's slots: with every slot
/// the host's environment names held by a running gate, the fixture gate this
/// test runs as a child, outside any gate, still finishes. The child role is
/// this test run again with the held slot directory in its environment, as a
/// run by hand has the host's.
#[test]
fn a_fixture_gate_finishes_while_every_host_slot_is_held() {
    if std::env::var_os(UNQUEUED_ROLE).is_some() {
        let fixture = fixture_repo();
        let stub = stub_bin_dir();
        let out = run_ci_local(fixture.path(), stub.path(), &["--stages=test"], &[]);
        assert!(out.status.success(), "{}", stderr_of(&out));
        return;
    }
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    common::write_executable(&stub.path().join("cargo"), HOLDING_CARGO);
    let work = common::tempdir().unwrap();
    let hold = work.path().join("hold");
    std::fs::create_dir(&hold).unwrap();
    std::fs::write(hold.join("holder"), "").unwrap();
    let order = work.path().join("order");
    let slots = work.path().join("slots");
    let real_path = std::env::var("PATH").unwrap_or_default();
    let mut holder = Command::new(ci_local_sh());
    holder
        .args(["--stages=test"])
        .current_dir(fixture.path())
        .env("PATH", format!("{}:{real_path}", stub.path().display()))
        .env("RWV_GATE_SLOTS", "1")
        .env("RWV_GATE_SLOT_DIR", &slots)
        .env("RWV_GATE_LANE", "seat")
        .env("GATE_NAME", "holder")
        .env("GATE_ORDER_FILE", &order)
        .env("GATE_HOLD_DIR", &hold)
        .env_remove("RWV_GATE_SLOT_HELD")
        .env_remove("RUST_TEST_THREADS")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let _holder = Gate(holder.spawn().unwrap());
    wait_for("the holder to hold the slot", || {
        started_gates(&order) == ["holder"]
    });

    let mut child = Command::new(std::env::current_exe().unwrap());
    child
        .args(common::test_name(a_fixture_gate_finishes_while_every_host_slot_is_held).selector())
        .env(UNQUEUED_ROLE, "1")
        .env("RWV_GATE_SLOTS", "1")
        .env("RWV_GATE_SLOT_DIR", &slots)
        .env_remove("RWV_GATE_SLOT_HELD")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = Gate(child.spawn().unwrap());
    wait_for("the fixture gate to finish without waiting", || {
        child.try_wait().unwrap().is_some()
    });
    assert!(child.wait().unwrap().success());
}
