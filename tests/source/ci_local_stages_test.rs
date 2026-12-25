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
//! leaves the tree as it found it; and every `cargo nextest run` and `cargo test`
//! it runs sees `TMPDIR` behind a symlink made inside the one it was handed, except on a
//! host that cannot make one, which says so. `--tier=seat` is the lint,
//! doc and drift stages and the suite without its slowest binaries;
//! `--tier=fixup` is the lint, doc and drift stages and no suite, and names the
//! commit whose suite result it reuses; `--tier=docs` is the drift stage, the
//! `docs` binary and the tests that read docs pages, and refuses when a path
//! outside `docs/` differs from the merge base. Each says which tier ran on
//! the terminal line.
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
[ -n \"${CI_LOCAL_TEST_HOLD_FILE:-}\" ] && { : > \"$CI_LOCAL_TEST_HOLD_FILE.started\"; while [ -e \"$CI_LOCAL_TEST_HOLD_FILE\" ]; do sleep 0.05; done; }\n\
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
    if [ \"${CI_LOCAL_TEST_WINDOWS_GNU_TARGET_INSTALLED:-1}\" = \"1\" ]; then\n\
        echo x86_64-pc-windows-gnu\n\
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

/// The answer every stub `cargo` gives the `cargo metadata` query the script
/// makes for the target directory it holds for the run.
const ANSWERS_METADATA: &str = "if [ \"$1\" = metadata ]; then \
printf '{\"workspace_root\":\"%s\",\"target_directory\":\"%s/target\"}\\n' \"$PWD\" \"$PWD\"; exit 0; fi\n\
[ -n \"${RWV_GATE_GROUND_PROOF:-}\" ] && printf '%s\\n' $(printf %s \"$RWV_GATE_GROUND\" | tr , ' ') >> \"$RWV_GATE_GROUND_PROOF\"\n";

/// The file beside a stub that holds the `CI_LOCAL_TEST_*` settings a test
/// hands it. A test stage runs its commands in a cleared environment, so a
/// stub there reads its settings from here, found through its own path.
const STUB_SETTINGS: &str = "ci-local-test-settings";

const SOURCES_STUB_SETTINGS: &str = "settings=\"${0%/*}/ci-local-test-settings\"\n\
[ -r \"$settings\" ] && . \"$settings\"\n";

/// Writes the `CI_LOCAL_TEST_*` pairs of `env` to [`STUB_SETTINGS`] in `dir`.
fn write_stub_settings(dir: &Path, env: &[(&str, &str)]) {
    let exports: String = env
        .iter()
        .filter(|(k, _)| k.starts_with("CI_LOCAL_TEST_"))
        .map(|(k, v)| format!("export {k}='{}'\n", v.replace('\'', "'\\''")))
        .collect();
    std::fs::write(dir.join(STUB_SETTINGS), exports).unwrap();
}

/// Writes `body`, a `#!` script, as the stub `name` in `dir`, reading the
/// settings beside it before anything in `body` runs.
fn write_stub(dir: &Path, name: &str, body: impl AsRef<str>) {
    let (shebang, rest) = body
        .as_ref()
        .split_once('\n')
        .expect("a stub starts with its #! line");
    common::write_executable(
        &dir.join(name),
        format!("{shebang}\n{SOURCES_STUB_SETTINGS}{rest}"),
    );
}

/// The release `.config/nextest.toml` pins, which `scripts/nextest-pinned.sh`
/// reads from there.
fn pinned_nextest() -> String {
    let config = std::fs::read_to_string(repo_root().join(".config/nextest.toml")).unwrap();
    config
        .lines()
        .find_map(|line| line.strip_prefix("nextest-version = \""))
        .and_then(|rest| rest.strip_suffix('"'))
        .expect(".config/nextest.toml pins a nextest-version")
        .to_owned()
}

/// Stands in for `scripts/nextest-pinned.sh` beside a copy of the script
/// under test: nothing to put on `PATH`.
const STUB_NEXTEST_PINNED: &str = "#!/bin/sh\nexit 0\n";

/// Stands in for `scripts/check-tools.sh` beside a copy of the script under
/// test, which the real one cannot find its list from.
const STUB_CHECK_TOOLS: &str = "#!/bin/sh\nexit 0\n";

/// Writes `body`, a `#!` script, as the stub `cargo` in `dir`, answering
/// `cargo metadata` before anything in `body` runs.
fn write_cargo_stub(dir: &Path, body: impl AsRef<str>) {
    let (shebang, rest) = body
        .as_ref()
        .split_once('\n')
        .expect("a stub starts with its #! line");
    write_stub(dir, "cargo", format!("{shebang}\n{ANSWERS_METADATA}{rest}"));
    let nextest = dir.join("cargo-nextest");
    if !nextest.exists() {
        common::write_executable(
            &nextest,
            format!(
                "#!/bin/sh\necho 'cargo-nextest {} (stub)'\n",
                pinned_nextest()
            ),
        );
    }
}

/// Refuses as `unshare` does on a kernel that denies unprivileged user
/// namespaces.
const STUB_UNSHARE_REFUSED: &str = "#!/bin/sh\n\
echo 'unshare: unshare failed: Operation not permitted' >&2\n\
exit 1\n";

/// Stands in for the checkout's own `scripts/test-kinds.sh`, which the
/// test-kinds stage runs from the working directory: it logs its argv.
const STUB_TEST_KINDS: &str = "#!/bin/sh\n\
printf 'STUB_TEST_KINDS: %s\\n' \"$*\"\n";

/// Stands in for the checkout's own `scripts/stop-kinds.sh`, which the
/// stop-crossing stage runs from the working directory: it logs its argv.
const STUB_STOP_KINDS: &str = "#!/bin/sh\n\
printf 'STUB_STOP_KINDS: %s\\n' \"$*\"\n";

/// A fixture's `tests/stop-kinds.tsv`: two kinds, one test reaching both, and
/// another reaching one.
const STOP_KINDS_TSV: &str = "# written by scripts/stop-kinds.sh\n\
sync rebase member replay\tscenario_harness_test::b\tb\n\
land none none relock\tscenario_harness_test::a\ta\n\
sync merge member replay\tscenario_harness_test::a\ta\n";

const STOP_KINDS_HEADER: &str = "==> cargo nextest run --config-file .config/nextest.toml --release --no-fail-fast \
     --features test-pause --test scenario -E test(=scenario_harness_test::a) | test(=scenario_harness_test::b) \
     (one stop of each kind tests/stop-kinds.tsv names, crossed)";

const TEST_KINDS_HEADER: &str =
    "==> every test in exactly one kind (scripts/test-kinds.sh --check --release --features test-pause)";

/// A directory holding stub `cargo`, `rustup` and `systemd-run` binaries
/// that log their argv, and an `unshare` that refuses, so the suite stages run
/// without the namespace whatever this host allows. Prepend it to `PATH` so
/// `scripts/ci-local.sh` never reaches a real build or model run, or depends
/// on this host's installed targets.
fn stub_bin_dir() -> tempfile::TempDir {
    let dir = common::tempdir().expect("tempdir");
    write_cargo_stub(dir.path(), STUB_CARGO);
    for (name, body) in [
        ("rustup", STUB_RUSTUP),
        ("systemd-run", STUB_SYSTEMD_RUN),
        ("unshare", STUB_UNSHARE_REFUSED),
        ("go", "#!/bin/sh\nexit 0\n"),
        ("node", "#!/bin/sh\nexit 0\n"),
        ("npm", "#!/bin/sh\nexit 0\n"),
        ("pnpm", "#!/bin/sh\nexit 0\n"),
        ("uv", "#!/bin/sh\nexit 0\n"),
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
    std::fs::write(root.join("docs/reference/migrations.md"), "generated\n").unwrap();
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
    std::fs::create_dir_all(root.join("scripts")).unwrap();
    common::write_executable(&root.join("scripts/test-kinds.sh"), STUB_TEST_KINDS);
    common::write_executable(&root.join("scripts/stop-kinds.sh"), STUB_STOP_KINDS);
    std::fs::create_dir_all(root.join("tests")).unwrap();
    std::fs::write(root.join("tests/stop-kinds.tsv"), STOP_KINDS_TSV).unwrap();
    std::fs::write(root.join(".gitignore"), "/target/\n").unwrap();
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
    script_command(script, cwd, stub_bin, args, extra_env)
        .output()
        .expect("ci-local.sh should run")
}

fn script_command(
    script: &Path,
    cwd: &Path,
    stub_bin: &Path,
    args: &[&str],
    extra_env: &[(&str, &str)],
) -> Command {
    let real_path = std::env::var("PATH").unwrap_or_default();
    let path = format!("{}:{real_path}", stub_bin.display());
    let mut cmd = crate::common::cleared_env::command(script);
    cmd.args(args).current_dir(cwd).env("PATH", path);
    cmd.env_remove("CI_LOCAL_TEST_DRIFT_FILE");
    cmd.env_remove("CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED");
    cmd.env_remove("CI_LOCAL_TEST_WINE_EXIT");
    cmd.env_remove("CI_LOCAL_TEST_DIST_EXIT");
    // The ambient-autocrlf stage sets this for the suite running this test;
    // inherited, it would read as the script setting it for a stage that
    // does not.
    cmd.env_remove("GIT_CONFIG_SYSTEM");
    cmd.env_remove("RWV_GATE_AMBIENT_GIT_CONFIG");
    // The gate exports its thread count to the suite running this test;
    // inherited, it would stand in for the count the script derives.
    cmd.env_remove("RUST_TEST_THREADS");
    // The caller's own, inherited, would stand in for the niceness a test
    // names.
    cmd.env_remove("RWV_GATE_NICE");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    write_stub_settings(stub_bin, extra_env);
    if script != ci_local_sh() && script.file_name() == ci_local_sh().file_name() {
        write_stub_settings(script.parent().unwrap(), extra_env);
    }
    cmd
}

fn stdout_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

const AMBIENT_AUTOCRLF_HEADER: &str =
    "==> cargo nextest run --config-file .config/nextest.toml --release --no-fail-fast --features test-pause \
     (ambient core.autocrlf=true, as Git for Windows installs it)";

const NO_TEST_PAUSE_HEADER: &str = "==> cargo nextest run --config-file .config/nextest.toml --no-fail-fast --test test_pause_build \
     --run-ignored all (built as releases build it: without test-pause)";

const HEADERS_IN_ORDER: &[&str] = &[
    "==> cargo fmt --all -- --check",
    "==> cargo clippy --all-targets -- -D warnings",
    "==> cargo clippy --all-targets --features test-pause -- -D warnings",
    "==> cargo clippy --locked --all-targets --features jj-engine -- -D warnings",
    "==> cargo clippy --locked --all-targets --features jj-engine,test-pause -- -D warnings",
    "==> cargo check --locked --manifest-path model/Cargo.toml --all-targets",
    "==> cargo clippy --locked --manifest-path model/Cargo.toml --all-targets -- -D warnings",
    "==> cargo doc --no-deps --document-private-items --lib --bins --examples (rustdoc warnings deny)",
    "==> explain artifacts up to date (no drift after regeneration)",
    "==> cargo check --locked --all-targets --features test-pause --target x86_64-pc-windows-msvc",
    "==> cargo clippy --locked --all-targets --target x86_64-pc-windows-msvc -- -D warnings",
    "==> cargo clippy --locked --all-targets --features jj-engine,test-pause --target x86_64-pc-windows-gnu -- -D warnings",
    "==> cargo check --locked --all-targets --features test-pause --target aarch64-apple-darwin",
    "==> cargo clippy --locked --all-targets --target aarch64-apple-darwin -- -D warnings",
    TEST_KINDS_HEADER,
    "==> cargo nextest run --config-file .config/nextest.toml --release --no-fail-fast --features test-pause",
    "==> cargo test --release --no-fail-fast --features test-pause --doc",
    STOP_KINDS_HEADER,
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
#[should_panic(expected = "expected 18 header/invocation comparisons")]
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
        HEADERS_IN_ORDER.len() - 1,
        "expected one cargo invocation per header but the test-kinds one:\n{stdout}"
    );
    assert_eq!(
        stdout
            .matches("STUB_TEST_KINDS: --check --release --features test-pause\n")
            .count(),
        1,
        "the test-kinds stage runs the checkout's guard once, over the suite's build:\n{stdout}"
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
        &["--stages=drift,fmt,doc,model-build,jj-build,clippy,no-test-pause,test-ambient-autocrlf,stop-kinds,test,test-kinds,apple,windows"],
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
        HEADERS_IN_ORDER.len() - 1
    );
    assert_eq!(stdout.matches("STUB_TEST_KINDS:").count(), 1);
}

#[test]
fn a_test_in_no_kind_fails_the_run_before_the_suite_runs() {
    let fixture = fixture_repo();
    common::write_executable(
        &fixture.path().join("scripts/test-kinds.sh"),
        "#!/bin/sh\necho 'test-kinds: 1 tests are in no kind' >&2\nexit 1\n",
    );
    let stub = stub_bin_dir();
    let out = run_ci_local(fixture.path(), stub.path(), &[], &[]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(stdout.contains(TEST_KINDS_HEADER), "{stdout}");
    assert!(
        stderr_of(&out).contains("test-kinds: 1 tests are in no kind"),
        "{}",
        stderr_of(&out)
    );
    assert!(
        !stdout.contains("==> cargo nextest run"),
        "the suite ran after the kinds guard failed:\n{stdout}"
    );
    assert!(!stdout.contains("All checks passed"), "{stdout}");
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
        "explain artifacts changed by regeneration — commit them (this check compares the regenerated docs/reference/explain, docs/reference/schemas, docs/reference/prime, docs/reference/refusals.md, docs/reference/migrations.md, docs/reference/doctor-findings.md and docs/internals/refusal-census.tsv against the index; it does not inspect files the generator does not write; an entry of doctor-findings.md that the state-to-choices table or the migration registry generates is changed there, not in the page)"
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
    assert!(stdout.contains(
        "STUB_CARGO: clippy --locked --all-targets --features jj-engine,test-pause --target x86_64-pc-windows-gnu -- -D warnings"
    ));
    assert!(
        !stdout.contains("windows cross-check skipped"),
        "should not skip when the target is installed:\n{stdout}"
    );
}

const NO_WINDOWS_TARGET: [(&str, &str); 2] = [
    ("CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED", "0"),
    ("CI_LOCAL_TEST_WINDOWS_GNU_TARGET_INSTALLED", "0"),
];

#[test]
fn windows_stage_skips_loudly_with_the_install_command_when_the_target_is_missing() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=windows"],
        &NO_WINDOWS_TARGET,
    );
    assert!(
        out.status.success(),
        "a missing target should skip, not fail: {}",
        stderr_of(&out)
    );
    let stdout = stdout_of(&out);
    for target in ["x86_64-pc-windows-msvc", "x86_64-pc-windows-gnu"] {
        assert!(
            stdout.contains(&format!(
                "windows cross-check skipped: {target} not installed — rustup target add {target}"
            )),
            "missing the loud skip line with its remedy:\n{stdout}"
        );
    }
    assert!(
        !stdout.contains("STUB_CARGO:"),
        "no cross-target command should have run:\n{stdout}"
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
    common::copy_executable(
        &repo_root().join("scripts/stage-env.sh"),
        &scripts.join("stage-env.sh"),
    );
    common::write_executable(&scripts.join("nextest-pinned.sh"), STUB_NEXTEST_PINNED);
    common::write_executable(&scripts.join("check-tools.sh"), STUB_CHECK_TOOLS);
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
        &[("CI_LOCAL_TEST_WINDOWS_GNU_TARGET_INSTALLED", "0")],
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
autocrlf=$(\"$CI_LOCAL_TEST_WRAPPER\" git config --get core.autocrlf || echo unset)\n\
printf '%s\\t%s\\t%s\\n' \"$*\" \"${RWV_GATE_AMBIENT_GIT_CONFIG:-unset}\" \"$autocrlf\" >> \"$CI_LOCAL_TEST_GIT_CONFIG_LOG\"\n\
exit \"${CI_LOCAL_TEST_CARGO_EXIT:-0}\"\n";

/// What one stub `cargo nextest run` saw of git's config.
struct SeenGitConfig {
    argv: String,
    /// `RWV_GATE_AMBIENT_GIT_CONFIG`, or `None` where it was unset.
    system: Option<PathBuf>,
    /// `core.autocrlf` as git read it through `scripts/nextest-env.sh`, which
    /// is how nextest starts every test.
    autocrlf: String,
}

/// Runs the script over `cwd` with a stub `cargo` recording, for every
/// `cargo nextest run`, its argv, `RWV_GATE_AMBIENT_GIT_CONFIG`, and the `core.autocrlf` git
/// reads through the real wrapper. The host's global config is emptied for the run; its system
/// config still reaches a stage that sets none, so only the ambient stage's
/// `core.autocrlf` is one a test can assert on.
fn run_recording_git_config(
    cwd: &Path,
    args: &[&str],
    cargo_exit: &str,
) -> (Vec<SeenGitConfig>, Output) {
    let stub = stub_bin_dir();
    write_cargo_stub(stub.path(), STUB_CARGO_RECORDING_GIT_CONFIG);
    let log_dir = common::tempdir().expect("tempdir");
    let log = log_dir.path().join("seen");
    let out = run_ci_local(
        cwd,
        stub.path(),
        args,
        &[
            ("CI_LOCAL_TEST_GIT_CONFIG_LOG", log.to_str().unwrap()),
            (
                "CI_LOCAL_TEST_WRAPPER",
                repo_root().join("scripts/nextest-env.sh").to_str().unwrap(),
            ),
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
        .filter(|seen| seen.argv.split(' ').next() == Some("nextest"))
        .collect();
    (seen, out)
}

/// The default run's third `cargo nextest run` reads `core.autocrlf=true` from a
/// system config of the stage's own, which is gone once it is done; the
/// others are given none.
#[test]
fn the_ambient_autocrlf_stage_runs_the_suite_under_a_system_config_that_converts() {
    let fixture = fixture_repo();
    let (seen, out) = run_recording_git_config(fixture.path(), &[], "0");
    assert!(out.status.success(), "{}", stderr_of(&out));
    let [plain, stop_kinds, ambient, unfeatured] = &seen[..] else {
        panic!(
            "expected four `cargo nextest run` runs; the stub saw {:?}",
            seen.iter().map(|s| &s.argv).collect::<Vec<_>>()
        );
    };
    for (stage, run) in [
        ("test", plain),
        ("stop-kinds", stop_kinds),
        ("no-test-pause", unfeatured),
    ] {
        assert_eq!(
            run.system, None,
            "the {stage} stage must not name a system config"
        );
    }
    let system = ambient
        .system
        .as_ref()
        .expect("the ambient-autocrlf stage must name its system config");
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
        .expect("the stage must name its system config");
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
    write_cargo_stub(stub.path(), STUB_CARGO_RECORDING_TMPDIR);
    for (name, body) in extra_stub {
        common::write_executable(&stub.path().join(name), body);
    }
    let log_dir = common::tempdir().expect("tempdir");
    let log = log_dir.path().join("seen");
    let real_path = std::env::var("PATH").unwrap_or_default();
    let mut cmd = crate::common::cleared_env::command(ci_local_sh());
    cmd.args(args)
        .current_dir(cwd)
        .env("PATH", format!("{}:{real_path}", stub.path().display()))
        .env("CI_LOCAL_TEST_TMPDIR_LOG", &log)
        .env("CI_LOCAL_TEST_CARGO_EXIT", cargo_exit)
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
    for var in [
        "CI_LOCAL_TEST_DRIFT_FILE",
        "CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED",
        "CI_LOCAL_TEST_WINE_EXIT",
        "GIT_CONFIG_SYSTEM",
        "RWV_GATE_AMBIENT_GIT_CONFIG",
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
    write_stub_settings(
        stub.path(),
        &[
            ("CI_LOCAL_TEST_TMPDIR_LOG", log.to_str().unwrap()),
            ("CI_LOCAL_TEST_CARGO_EXIT", cargo_exit),
        ],
    );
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
        &["--stages=test-ambient-autocrlf"],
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
    let (seen, out) = run_recording_tmpdir(
        fixture.path(),
        &inside,
        &["--stages=test-ambient-autocrlf"],
        "0",
        &[],
    );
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

/// Every `cargo nextest run` and `cargo test` the script runs sees `TMPDIR` as a symlink, made inside
/// the `TMPDIR` the script was handed and pointing at a directory beside it,
/// and nothing of it is left once the stage is done.
///
/// The population is read from the runs rather than listed: the default run,
/// asserted to have run the suite once per test stage, so a stage that
/// stopped running the suite fails here rather than leaving nothing to check.
#[test]
fn every_cargo_test_runs_with_tmpdir_behind_a_symlink_inside_the_handed_one() {
    let test_stages = [
        "test",
        "test (doctests)",
        "stop-kinds",
        "test-ambient-autocrlf",
        "no-test-pause",
    ];
    let fixture = fixture_repo();
    let handed = common::tempdir().expect("tempdir");
    let (seen, out) = run_recording_tmpdir(fixture.path(), handed.path(), &[], "0", &[]);
    assert!(out.status.success(), "{}", stderr_of(&out));

    let tests: Vec<&SeenTmpdir> = seen
        .iter()
        .filter(|s| matches!(s.argv.split(' ').next(), Some("nextest" | "test")))
        .collect();
    assert_eq!(
        tests.len(),
        test_stages.len(),
        "expected one suite run per test stage {test_stages:?}; the stub saw {:?}",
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
        seen.len() == 2 && seen.iter().all(|run| run.is_link),
        "the red run, doctests included, must still have been under the link"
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

/// A suite run that leaves a home under the suite's temp root fails its stage
/// and names what it left.
#[test]
fn a_suite_run_that_leaves_a_test_home_fails_the_stage_and_names_it() {
    let leaking_cargo = format!(
        "#!/bin/sh\n{SOURCES_STUB_SETTINGS}{ANSWERS_METADATA}\
         mkdir -p \"$TMPDIR/rwv-tests-home/4242-0\"\nexit 0\n"
    );
    let fixture = fixture_repo();
    let handed = common::tempdir().expect("tempdir");
    let (_, out) = run_recording_tmpdir(
        fixture.path(),
        handed.path(),
        &["--stages=test"],
        "0",
        &[("cargo", leaking_cargo.as_str())],
    );
    assert!(!out.status.success(), "{}", stdout_of(&out));
    assert!(
        stderr_of(&out).contains("FAIL: the run left test homes under")
            && stderr_of(&out).contains("4242-0"),
        "{}",
        stderr_of(&out)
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
        &["--stages=test-ambient-autocrlf"],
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
        stderr_of(&out).contains("NOTICE: leaked test homes are unchecked"),
        "a leak check that cannot run must say so: {}",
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
    write_stub(
        stub.path(),
        "sccache",
        "#!/bin/sh\nprintf '%s %s\\n' \"$1\" \"$TMPDIR\" >> \"$CI_LOCAL_TEST_SERVER_LOG\"\n",
    );
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=test-ambient-autocrlf"],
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
        format!("--start-server {}\n", common::native(handed.path())),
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
    write_stub(
        stub.path(),
        "sccache",
        "#!/bin/sh\nprintf '%s %s %s\\n' \"$$\" \"$(pwd)\" \"${SCCACHE_IDLE_TIMEOUT:-unset}\" >> \"$CI_LOCAL_TEST_SERVER_LOG\"\n\
         while [ ! -e \"$CI_LOCAL_TEST_SERVER_LOG.go\" ]; do sleep 0.02; done\n",
    );
    let go = log.with_extension("go");
    let run = script_command(
        &ci_local_sh(),
        fixture.path(),
        stub.path(),
        &["--stages=test-ambient-autocrlf"],
        &[
            ("RUSTC_WRAPPER", "sccache"),
            ("CI_LOCAL_TEST_SERVER_LOG", log.to_str().unwrap()),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ],
    )
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .spawn()
    .expect("ci-local.sh should start");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let logged = loop {
        let logged = std::fs::read_to_string(&log).unwrap_or_default();
        if logged.ends_with('\n') {
            break logged;
        }
        if std::time::Instant::now() >= deadline {
            std::fs::write(&go, "").unwrap();
            panic!("the server never started: {:?}", run.wait_with_output());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let fields: Vec<&str> = logged.split_whitespace().collect();
    let session = fields
        .first()
        .and_then(|pid| pid.parse().ok())
        .map(|pid| nix::unistd::getsid(Some(nix::unistd::Pid::from_raw(pid))));
    std::fs::write(&go, "").unwrap();
    let out = run.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", stderr_of(&out));
    assert_eq!(fields.len(), 3, "one start expected, saw {logged:?}");
    assert_eq!(
        session.map(|sid| sid.map(|sid| sid.to_string())),
        Some(Ok(fields[0].to_owned())),
        "the server must lead its own session"
    );
    assert_eq!(fields[1], "/", "the server must start with cwd at /");
    assert_eq!(
        fields[2], "14400",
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
    write_cargo_stub(stub.path(), "#!/bin/sh\n\"$RUSTC_WRAPPER\" rustc -V\n");
    write_stub(
        stub.path(),
        "sccache",
        "#!/bin/sh\nprintf '%s | %s\\n' \"$*\" \"$TMPDIR\" >> \"$CI_LOCAL_TEST_SERVER_LOG\"\n",
    );
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--stages=test-ambient-autocrlf"],
        &[
            ("TMPDIR", handed.path().to_str().unwrap()),
            ("RUSTC_WRAPPER", "sccache"),
            ("CI_LOCAL_TEST_SERVER_LOG", log.to_str().unwrap()),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let outer = common::native(handed.path());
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

/// The cache a compile runs through as cargo resolves it: from the
/// environment where it is set there, else from the config file. The stub
/// stands in for cargo's own resolution of a config naming `sccache`.
const CARGO_RESOLVING_ITS_WRAPPER: &str = "#!/bin/sh\n\"${RUSTC_WRAPPER-sccache}\" rustc -V\n";

/// Every start of the cache server, and every compile, `sccache` saw: its
/// arguments and the `TMPDIR` it ran with.
fn cache_server_seen(
    cwd: &Path,
    handed: &Path,
    extra_env: &[(&str, &str)],
    unset: &[&str],
) -> (Output, Vec<String>) {
    let log_dir = common::tempdir().expect("tempdir");
    let log = log_dir.path().join("server");
    let stub = stub_bin_dir();
    write_cargo_stub(stub.path(), CARGO_RESOLVING_ITS_WRAPPER);
    write_stub(
        stub.path(),
        "sccache",
        "#!/bin/sh\nprintf '%s | %s\\n' \"$*\" \"$TMPDIR\" >> \"$CI_LOCAL_TEST_SERVER_LOG\"\n",
    );
    let mut env = vec![
        ("TMPDIR", handed.to_str().unwrap()),
        ("CI_LOCAL_TEST_SERVER_LOG", log.to_str().unwrap()),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ];
    env.extend_from_slice(extra_env);
    let mut cmd = script_command(
        &ci_local_sh(),
        cwd,
        stub.path(),
        &["--stages=test-ambient-autocrlf"],
        &env,
    );
    for name in unset {
        cmd.env_remove(name);
    }
    let out = cmd.output().expect("ci-local.sh should run");
    let logged = std::fs::read_to_string(&log).unwrap_or_default();
    (out, logged.lines().map(str::to_owned).collect())
}

/// A weave names its compiler cache in the cargo config it surfaces at its
/// root, not in the environment: a run there wraps that cache as it wraps
/// one the environment names, so no server it starts holds the run's own
/// TMPDIR.
#[test]
fn a_cache_a_cargo_config_names_is_started_under_the_handed_tmpdir() {
    let fixture = fixture_repo();
    std::fs::create_dir_all(fixture.path().join(".cargo")).unwrap();
    std::fs::write(
        fixture.path().join(".cargo/config.toml"),
        "[build]\nrustc-wrapper = \"sccache\"\n",
    )
    .unwrap();
    let handed = common::tempdir().expect("tempdir");
    let cargo_home = common::tempdir().expect("tempdir");
    let (out, seen) = cache_server_seen(
        fixture.path(),
        handed.path(),
        &[("CARGO_HOME", cargo_home.path().to_str().unwrap())],
        &["RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER"],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let outer = common::native(handed.path());
    assert_eq!(
        seen.first().map(String::as_str),
        Some(format!("--start-server | {outer}").as_str()),
        "the server must start under the handed TMPDIR before any compile: {seen:?}"
    );
    assert!(
        seen.iter()
            .filter(|line| line.starts_with("--start-server"))
            .all(|line| *line == format!("--start-server | {outer}")),
        "no server may start under the run's own TMPDIR: {seen:?}"
    );
}

/// A gate run inside another is handed that gate's per-run link as its
/// TMPDIR, which goes when the outer run ends: the server starts under the
/// root above both.
#[test]
fn a_gate_inside_a_gate_starts_the_cache_server_under_the_outermost_tmpdir() {
    let fixture = fixture_repo();
    let root = common::tempdir().expect("tempdir");
    let inner = root.path().join("rwv-gate-tmp.outer").join("link");
    std::fs::create_dir_all(&inner).unwrap();
    let (out, seen) =
        cache_server_seen(fixture.path(), &inner, &[("RUSTC_WRAPPER", "sccache")], &[]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let outermost = root.path().display().to_string();
    assert!(
        seen.iter()
            .filter(|line| line.starts_with("--start-server"))
            .all(|line| *line == format!("--start-server | {outermost}")),
        "every server start must hold the outermost TMPDIR: {seen:?}"
    );
}

const FLOOR_HEADER: &str =
    "==> cargo nextest run --config-file .config/nextest.toml --release --no-fail-fast --features test-pause (against the oldest git rwv runs on)";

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
    common::copy_executable(
        &repo_root().join("scripts/stage-env.sh"),
        &scripts.join("stage-env.sh"),
    );
    for (path, body) in [
        (
            scripts.join("nextest-pinned.sh"),
            STUB_NEXTEST_PINNED.to_owned(),
        ),
        (
            scripts.join("check-tools.sh"),
            STUB_CHECK_TOOLS.to_owned(),
        ),
        (
            scripts.join("git-floor.sh"),
            format!(
                "#!/bin/sh\nif [ \"$1\" = --print-release ]; then echo 2.43.0; else echo '{}'; fi\n",
                bin.display()
            ),
        ),
        (
            scripts.join("scale-matrix.py"),
            format!("#!/bin/sh\n{SOURCES_STUB_SETTINGS}echo \"STUB_SCALE_MATRIX: $*\"\nexit \"${{CI_LOCAL_TEST_SCALE_EXIT:-0}}\"\n"),
        ),
        (
            scripts.join("docs-readers.sh"),
            format!("#!/bin/sh\n{SOURCES_STUB_SETTINGS}echo \"STUB_DOCS_READERS: $*\"\nexit \"${{CI_LOCAL_TEST_DOCS_READERS_EXIT:-0}}\"\n"),
        ),
        (
            scripts.join("dist-pinned.sh"),
            format!("#!/bin/sh\necho '{}'\n", bin.display()),
        ),
        (
            bin.join("dist"),
            "#!/bin/sh\necho \"STUB_DIST: $*\"\nexit \"${CI_LOCAL_TEST_DIST_EXIT:-0}\"\n".to_owned(),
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
            .matches("STUB_CARGO: nextest run --config-file .config/nextest.toml --release --no-fail-fast --features test-pause")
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

/// CI's jj job splits the suite into parts by hand, so a binary no part names
/// would run on git's engine alone. Two do: `tool_matrix` runs only where it is
/// asked for, and `test_pause_build` is about a build the jj suite never makes.
#[test]
fn every_test_binary_is_in_one_part_of_cis_jj_job() {
    let workflow =
        std::fs::read_to_string(repo_root().join(".github/workflows/ci-checks.yml")).unwrap();
    assert!(
        workflow.contains("scripts/jj-suite.sh --engine jj --keep-going $PART"),
        "ci-checks.yml runs no jj suite"
    );
    let mut in_parts: Vec<String> = workflow
        .lines()
        .filter_map(|line| line.trim().strip_prefix("args: "))
        .filter(|args| !args.starts_with("--autocrlf"))
        .flat_map(str::split_whitespace)
        .filter(|word| *word != "--test")
        .map(str::to_owned)
        .collect();
    in_parts.sort();
    let mut binaries: Vec<String> = std::fs::read_dir(repo_root().join("tests"))
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.path().join("main.rs").is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !["tool_matrix", "test_pause_build"].contains(&name.as_str()))
        .chain(["--lib".to_owned()])
        .collect();
    binaries.sort();
    assert_eq!(in_parts, binaries);
}

const DIST_HEADER: &str =
    "==> dist generate --mode=ci --check (the cargo-dist release dist-workspace.toml pins)";

/// The stage fetches a binary on first use, so no default run and no tier but
/// release reaches it.
#[test]
fn only_the_named_stage_and_the_release_tier_run_the_dist_stage() {
    let stub = stub_bin_dir();
    for (args, runs) in [
        (&[][..], false),
        (&["--tier=seat"][..], false),
        (&["--tier=release"][..], true),
        (&["--stages=dist"][..], true),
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
        assert_eq!(stdout_of(&out).contains(DIST_HEADER), runs, "{args:?}");
        if runs {
            assert!(
                stdout_of(&out).contains("STUB_DIST: generate --mode=ci --check"),
                "{args:?}: {}",
                stdout_of(&out)
            );
        }
    }
}

/// A red names `dist generate` as the fix and keeps dist's own exit status.
#[test]
fn a_red_dist_stage_names_dist_generate_as_the_fix() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let (_scripts, ci_local) = ci_local_beside_a_stub_floor_script();
    let out = run_script(
        &ci_local,
        fixture.path(),
        stub.path(),
        &["--stages=dist"],
        &[("CI_LOCAL_TEST_DIST_EXIT", "3")],
    );
    assert_eq!(out.status.code(), Some(3), "{}", stderr_of(&out));
    assert!(
        stderr_of(&out).contains("run `dist generate`"),
        "{}",
        stderr_of(&out)
    );
}

/// CI runs the dist stage, and the version it checks against is the one
/// dist-workspace.toml pins, read by the fetch script, never a copy here.
#[test]
fn ci_runs_the_dist_stage() {
    let workflow =
        std::fs::read_to_string(repo_root().join(".github/workflows/ci-checks.yml")).unwrap();
    assert!(
        workflow.contains("run: ./scripts/ci-local.sh --stages=dist"),
        "ci-checks.yml runs no dist stage"
    );
}

#[test]
fn each_tier_names_itself_and_its_stages_on_the_terminal_line() {
    let stub = stub_bin_dir();
    for (tier, line) in [
        (
            "seat",
            "All checks passed (tier: seat; stages: fmt,clippy,jj-build,model-build,doc,drift,no-test-pause,test-inner).",
        ),
        (
            "release",
            "All checks passed (tier: release; stages: fmt,clippy,jj-build,model-build,doc,drift,windows,apple,test-kinds,test,stop-kinds,test-ambient-autocrlf,no-test-pause,e2e-content,kill-matrix,scenario-collisions,stop-crossing,tool-matrix,scale-matrix,git-floor,model-check,book,dist,docs-readers).",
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
    for arg in ["--tier=bogus", "--tier=", "--tier=inner", "--tier=landing"] {
        let out = run_ci_local(fixture.path(), stub.path(), &[arg], &[]);
        assert!(!out.status.success(), "{arg} should be refused");
        let tier = arg.trim_start_matches("--tier=");
        assert!(
            stderr_of(&out).contains(&format!(
                "unknown tier: {tier} (valid: fixup,docs,seat,release)"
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
        ["--stages=fmt", "--tier=release"],
        ["--tier=seat", "--tier=release"],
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
                && stderr.contains("--tier=fixup|docs|seat|release | --stages="),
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
printf '%s\\t%s\\t%s\\n' \"$*\" \"${RUST_TEST_THREADS:-unset}\" \"${NEXTEST_TEST_THREADS:-unset}\" >> \"$CI_LOCAL_TEST_THREADS_LOG\"\n\
exit 0\n";

/// The `RUST_TEST_THREADS` each `cargo nextest run` the script runs was handed, on a
/// host reporting `cores` online, with `caller` as the caller's own setting.
fn test_threads_handed(cores: &str, caller: Option<&str>) -> Vec<String> {
    let fixture = common::tempdir().expect("tempdir");
    let stub = stub_bin_dir();
    write_cargo_stub(stub.path(), STUB_CARGO_RECORDING_THREADS);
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
        .filter(|line| line.starts_with("nextest "))
        .map(|line| {
            let columns: Vec<&str> = line.split('\t').collect();
            assert_eq!(
                columns[1], columns[2],
                "nextest runs as many tests at once as RUST_TEST_THREADS says: {line}"
            );
            columns[1].to_owned()
        })
        .collect();
    assert_eq!(
        seen.len(),
        3,
        "every test stage ran cargo nextest run once: {seen:?}"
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

/// Without `--no-fail-fast` the runner stops at the first failing test and
/// every later test is unrun rather than green, so every run of the suite
/// the script makes, in every stage, carries it.
#[test]
fn every_suite_run_in_every_stage_runs_to_the_end_past_a_failing_test() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let (_scripts, ci_local) = ci_local_beside_a_stub_floor_script();
    let out = run_script(
        &ci_local,
        fixture.path(),
        stub.path(),
        &["--stages=test,stop-kinds,test-ambient-autocrlf,no-test-pause,test-inner,git-floor,kill-matrix,stop-crossing,tool-matrix"],
        &[],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    let runs: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("STUB_CARGO: "))
        .filter(|argv| argv.starts_with("nextest run ") || argv.starts_with("test "))
        .collect();
    assert_eq!(runs.len(), 10, "nine suite runs and the doctests: {runs:?}");
    for run in runs {
        assert!(run.contains(" --no-fail-fast"), "{run}");
    }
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

const SCENARIO_COLLISIONS_HEADER: &str = "--test scenario (each scenario again, with collisions)";

const E2E_CONTENT_HEADER: &str = "(with the content check on)";

/// The content check doubles the scenario binary, so no default run and no
/// tier but release reaches it, and it alone turns the check on.
#[test]
fn only_the_named_stage_and_the_release_tier_run_e2e_with_the_content_check() {
    let stub = stub_bin_dir();
    for (args, runs) in [
        (&[][..], false),
        (&["--tier=seat"][..], false),
        (&["--tier=release"][..], true),
        (&["--stages=e2e-content"][..], true),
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
            stdout_of(&out).contains(E2E_CONTENT_HEADER),
            runs,
            "{args:?}:\n{}",
            stdout_of(&out)
        );
    }
    let script = std::fs::read_to_string(ci_local_sh()).unwrap();
    assert_eq!(
        script.matches("env RWV_SCENARIO_CONTENT=1 ").count(),
        1,
        "one stage turns the content check on"
    );
}

/// The collision run doubles the scenario binary, so no default run and no
/// tier but release reaches it, and it alone turns the collisions on.
#[test]
fn only_the_named_stage_and_the_release_tier_run_the_scenario_collisions() {
    let stub = stub_bin_dir();
    for (args, runs) in [
        (&[][..], false),
        (&["--tier=seat"][..], false),
        (&["--tier=release"][..], true),
        (&["--stages=scenario-collisions"][..], true),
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
            stdout_of(&out).contains(SCENARIO_COLLISIONS_HEADER),
            runs,
            "{args:?}:\n{}",
            stdout_of(&out)
        );
    }
    let script = std::fs::read_to_string(ci_local_sh()).unwrap();
    assert_eq!(
        script.matches("env RWV_SCENARIO_COLLISIONS=1 ").count(),
        1,
        "one stage turns the collisions on"
    );
}

const STOP_CROSSING_HEADER: &str =
    "--test scenario (every kind of stop each scenario reaches, crossed)";

/// The whole crossing costs minutes, so no default run and no tier but
/// release reaches it; it checks the committed census against its own.
#[test]
fn only_the_named_stage_and_the_release_tier_run_the_whole_crossing() {
    let stub = stub_bin_dir();
    for (args, runs) in [
        (&[][..], false),
        (&["--tier=seat"][..], false),
        (&["--tier=release"][..], true),
        (&["--stages=stop-crossing"][..], true),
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
        let stdout = stdout_of(&out);
        assert_eq!(
            stdout.contains(STOP_CROSSING_HEADER),
            runs,
            "{args:?}:\n{stdout}"
        );
        assert_eq!(
            stdout
                .lines()
                .any(|line| line.starts_with("STUB_STOP_KINDS: ")),
            runs,
            "{args:?}:\n{stdout}"
        );
    }
}

/// One stop of each kind is in the full gate, and the seat tier, which runs no
/// scenario binary, leaves it out.
#[test]
fn the_full_gate_and_the_release_tier_cross_one_stop_of_each_kind() {
    let stub = stub_bin_dir();
    for (args, runs) in [
        (&[][..], true),
        (&["--tier=seat"][..], false),
        (&["--tier=release"][..], true),
        (&["--stages=stop-kinds"][..], true),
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
            stdout_of(&out).contains(STOP_KINDS_HEADER),
            runs,
            "{args:?}:\n{}",
            stdout_of(&out)
        );
    }
}

#[test]
fn the_stop_kinds_stage_refuses_where_the_census_file_is_missing() {
    let fixture = fixture_repo();
    std::fs::remove_file(fixture.path().join("tests/stop-kinds.tsv")).unwrap();
    let stub = stub_bin_dir();
    let out = run_ci_local(fixture.path(), stub.path(), &["--stages=stop-kinds"], &[]);
    assert!(!out.status.success(), "{}", stdout_of(&out));
    assert!(
        stderr_of(&out).contains(
            "tests/stop-kinds.tsv is missing; scripts/ci-local.sh --stages=stop-crossing writes it"
        ),
        "{}",
        stderr_of(&out)
    );
}

/// Only the two crossing stages turn crossing on, each its own way.
#[test]
fn only_the_crossing_stages_turn_the_crossing_on() {
    let script = std::fs::read_to_string(ci_local_sh()).unwrap();
    for (stage, setting) in [
        (
            "stop-kinds",
            "env RWV_STOP_CROSSING=chosen RWV_STOP_CHOSEN=\"$stop_kinds\" ",
        ),
        (
            "stop-crossing",
            "env RWV_STOP_CROSSING=run RWV_STOP_CENSUS=\"$stop_census\" ",
        ),
    ] {
        let body = script
            .split(&format!("if run_stage {stage}; then"))
            .nth(1)
            .and_then(|rest| rest.split("\nfi\n").next())
            .unwrap_or_else(|| panic!("a {stage} stage"));
        assert!(body.contains(setting), "{stage}:\n{body}");
    }
    assert_eq!(
        script.matches("env RWV_STOP_CROSSING=").count(),
        2,
        "{script}"
    );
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
        stage.contains(
            "env RWV_KILL_MATRIX=run RWV_TEST_FSYNC=1 NEXTEST_TEST_THREADS=\"$RUST_TEST_THREADS\" cargo nextest run"
        ),
        "{stage}"
    );
}

/// Every stage runs with rwv's publish fsyncs off but the one that kills
/// processes mid-publish.
#[test]
fn the_gate_turns_the_fsync_switch_off_for_every_stage_but_the_kill_matrix() {
    let script = std::fs::read_to_string(ci_local_sh()).unwrap();
    let stage_env = std::fs::read_to_string(repo_root().join("scripts/stage-env.sh")).unwrap();
    assert_eq!(
        stage_env.matches("\"RWV_TEST_FSYNC=0\"").count(),
        1,
        "the stage environment sets it once"
    );
    assert_eq!(
        script.matches("RWV_TEST_FSYNC=1").count(),
        1,
        "only the kill-matrix stage holds it on"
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
        stage.contains(
            "env RWV_TOOL_MATRIX=run NEXTEST_TEST_THREADS=\"$RUST_TEST_THREADS\" cargo nextest run"
        ),
        "{stage}"
    );
}

const SCALE_MATRIX_HEADER: &str = "==> scale-matrix: each verb's git processes, network contacts and writes where nothing changed";

/// The stage builds a weave of sixty members and runs every verb in it, so no
/// default run and no tier but release reaches it; it builds the release
/// binary, hands its path to the script, and fails with the script's status.
#[test]
fn only_the_named_stage_and_the_release_tier_run_the_scale_matrix() {
    let stub = stub_bin_dir();
    for (args, runs) in [
        (&[][..], false),
        (&["--tier=seat"][..], false),
        (&["--tier=release"][..], true),
        (&["--stages=scale-matrix"][..], true),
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
        let stdout = stdout_of(&out);
        assert_eq!(
            stdout.contains(SCALE_MATRIX_HEADER),
            runs,
            "{args:?}:\n{stdout}"
        );
        if runs {
            assert!(
                stdout.contains("STUB_CARGO: build --release --bin rwv"),
                "{stdout}"
            );
            assert!(
                stdout.contains("STUB_SCALE_MATRIX: --rwv ")
                    && stdout.contains("/target/release/rwv"),
                "{stdout}"
            );
        }
    }
}

#[test]
fn a_failing_scale_matrix_fails_the_stage() {
    let stub = stub_bin_dir();
    let fixture = fixture_repo();
    let (_scripts, ci_local) = ci_local_beside_a_stub_floor_script();
    let out = run_script(
        &ci_local,
        fixture.path(),
        stub.path(),
        &["--stages=scale-matrix"],
        &[("CI_LOCAL_TEST_SCALE_EXIT", "1")],
    );
    assert!(!out.status.success(), "{}", stdout_of(&out));
    assert!(
        !stdout_of(&out).contains("All checks passed"),
        "{}",
        stdout_of(&out)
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
        format!(
            "{CAPPED_SCOPE}3600 {} lines release\n",
            common::native(&model)
        )
    );
    let ran = std::fs::read_to_string(logs.join("1.log")).expect("the first line's log");
    assert!(
        ran.starts_with(&format!("{CAPPED_SCOPE}3600 {} ", common::native(&model))),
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
    let lock_tool = ["flock", "perl"]
        .into_iter()
        .find(|tool| {
            crate::common::cleared_env::command("sh")
                .args(["-c", "command -v \"$1\"", "sh", tool])
                .output()
                .is_ok_and(|found| found.status.success())
        })
        .expect("flock or perl is on PATH");
    for tool in [
        "bash", "mktemp", "sleep", "cat", "rm", "getconf", "dirname", "mkdir", "date", lock_tool,
    ] {
        let found = crate::common::cleared_env::command("sh")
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
    let out = crate::common::cleared_env::command(ci_local_sh())
        .arg("--stages=model-check")
        .current_dir(fixture.path())
        .env_clear()
        .env("PATH", bin.path())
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
    crate::common::cleared_env::command("kill")
        .args(["-0", pid])
        .output()
        .expect("kill should run")
        .status
        .success()
}

/// A stage that never returns is cut off at the bound: the script names the
/// stage that was running, exits with its own status, and leaves nothing of
/// the run alive.
///
/// The stage is known to have begun, by the pid file its stub writes, before
/// the run's end is read, and the bound is wide enough that a starved host
/// reaches the stage inside it: a 2s bound once ran out before the first
/// stage, which reads as no stage running.
#[test]
fn a_hung_stage_is_cut_off_at_the_bound_and_nothing_survives() {
    let stub = common::tempdir().expect("tempdir");
    let pids = stub.path().join("pids");
    write_cargo_stub(
        stub.path(),
        format!(
            "#!/bin/sh\nsleep 600 &\nprintf '%s %s\\n' \"$$\" \"$!\" > '{}'\nwait\n",
            pids.display()
        ),
    );
    common::write_executable(&stub.path().join("rustup"), STUB_RUSTUP);
    let fixture = fixture_repo();
    let mut gate = script_command(
        &ci_local_sh(),
        fixture.path(),
        stub.path(),
        &["--stages=fmt"],
        &[("RWV_GATE_TIMEOUT_SECS", "15")],
    )
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .spawn()
    .expect("ci-local.sh should run");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while !pids.exists() && gate.try_wait().unwrap().is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "the hung stage never began and the run never ended"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let out = gate.wait_with_output().unwrap();
    assert!(
        pids.exists(),
        "the run ended before its stage began: {}",
        stderr_of(&out)
    );
    assert_eq!(out.status.code(), Some(124), "{}", stderr_of(&out));
    let err = stderr_of(&out);
    assert!(
        err.contains("RWV_GATE_TIMEOUT_SECS=15 reached while running: cargo fmt --all -- --check"),
        "{err}"
    );
    let recorded = std::fs::read_to_string(&pids).expect("the stub ran");
    for pid in recorded.split_whitespace() {
        assert!(!process_is_alive(pid), "pid {pid} survived the cut-off");
    }
}

/// The cut signals the run's process group, and a test runner puts each test
/// in a group of its own, so a leaked child that ignores SIGTERM and has a
/// session of its own is outside it. Where the host makes a pid namespace
/// around the stage, ending the stage ends everything in it.
#[test]
fn a_test_child_that_ignores_sigterm_does_not_outlive_the_bound() {
    if !host_makes_the_gate_pid_namespace() {
        return;
    }
    let nonce = format!("777.{}", std::process::id());
    let stubs = common::tempdir().expect("tempdir");
    write_cargo_stub(
        stubs.path(),
        format!("#!/bin/sh\nsetsid sh -c 'trap \"\" TERM; exec sleep {nonce}' &\nwait\n"),
    );
    let fixture = fixture_repo();
    let out = script_command(
        &ci_local_sh(),
        fixture.path(),
        stubs.path(),
        &["--stages=test-ambient-autocrlf"],
        &[
            ("RWV_GATE_TIMEOUT_SECS", "20"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ],
    )
    .output()
    .expect("ci-local.sh should run");
    assert_eq!(out.status.code(), Some(124), "{}", stderr_of(&out));
    assert!(
        !stderr_of(&out).contains("gate containment is off"),
        "{}",
        stderr_of(&out)
    );
    let survivors = || {
        std::fs::read_dir("/proc")
            .unwrap()
            .filter_map(|entry| std::fs::read(entry.ok()?.path().join("cmdline")).ok())
            .filter(|cmdline| String::from_utf8_lossy(cmdline).contains(&nonce))
            .count()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while survivors() > 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(
        survivors(),
        0,
        "a child that ignores SIGTERM survived the cut-off"
    );
}

/// The first process of a pid namespace adopts every orphan in it, so the
/// stage's command must not be that process: nextest never reaps what it did
/// not start, and a finished orphan stays a zombie that `kill -0` still
/// finds, which `rwv each`'s tests read as a process left running.
#[test]
fn an_orphan_a_test_leaves_is_reaped_when_it_ends() {
    if !host_makes_the_gate_pid_namespace() || common::skip_without_tool("python3") {
        return;
    }
    let stubs = common::tempdir().expect("tempdir");
    write_cargo_stub(
        stubs.path(),
        "#!/bin/sh\n\
         exec python3 -c 'import os, time\n\
         r, w = os.pipe()\n\
         if os.fork() == 0:\n\
        \x20   orphan = os.fork()\n\
        \x20   if orphan == 0:\n\
        \x20       time.sleep(1)\n\
        \x20       os._exit(0)\n\
        \x20   os.write(w, str(orphan).encode())\n\
        \x20   os._exit(0)\n\
         os.wait()\n\
         orphan = int(os.read(r, 20))\n\
         time.sleep(3)\n\
         print(\"ORPHAN_STILL_THERE\" if os.path.exists(\"/proc/%d\" % orphan) else \"ORPHAN_GONE\")\n\
         '\n",
    );
    let fixture = fixture_repo();
    let out = script_command(
        &ci_local_sh(),
        fixture.path(),
        stubs.path(),
        &["--stages=test-ambient-autocrlf"],
        &[("GIT_CONFIG_GLOBAL", "/dev/null")],
    )
    .output()
    .expect("ci-local.sh should run");
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(stdout.contains("ORPHAN_GONE"), "{stdout}");
    assert!(!stdout.contains("ORPHAN_STILL_THERE"), "{stdout}");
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

fn niceness_of(pid: u32) -> i32 {
    let out = crate::common::cleared_env::command("ps")
        .args(["-o", "nice=", "-p", &pid.to_string()])
        .output()
        .expect("ps runs");
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .expect("ps prints a niceness")
}

/// Runs the gate `raised` nicer than this test runs, with a `cargo` that
/// records the niceness of each process it runs as.
fn run_niced_recording(
    raised: i32,
    args: &[&str],
    extra_env: &[(&str, &str)],
) -> (Output, Vec<i32>) {
    let stub = stub_bin_dir();
    let seen = stub.path().join("niceness");
    write_cargo_stub(
        stub.path(),
        format!(
            "#!/bin/sh\nprintf 'STUB_CARGO: %s\\n' \"$*\"\nps -o nice= -p $$ | tr -d ' ' >> '{}'\n",
            seen.display()
        ),
    );
    let fixture = fixture_repo();
    let script = ci_local_sh();
    let mut nice_args = vec![
        "-n".to_owned(),
        raised.to_string(),
        script.display().to_string(),
    ];
    nice_args.extend(args.iter().map(|a| (*a).to_owned()));
    let nice_args: Vec<&str> = nice_args.iter().map(String::as_str).collect();
    let out = run_script(
        Path::new("nice"),
        fixture.path(),
        stub.path(),
        &nice_args,
        extra_env,
    );
    let recorded = std::fs::read_to_string(&seen)
        .unwrap_or_default()
        .lines()
        .map(|l| l.parse().expect("a niceness"))
        .collect();
    (out, recorded)
}

/// RWV_GATE_NICE names the niceness every process of the run runs at, not a
/// step from the niceness the gate started at.
#[test]
fn every_process_of_a_run_runs_at_the_niceness_it_names() {
    let started = (niceness_of(std::process::id()) + 2).min(19);
    let named = (started + 3).clamp(0, 19);
    let (out, recorded) = run_niced_recording(
        2,
        &["--stages=fmt,clippy"],
        &[("RWV_GATE_NICE", &named.to_string())],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    assert_eq!(recorded, [named, named, named], "{}", stdout_of(&out));
}

/// Unset, the run keeps the niceness it was started at.
#[test]
fn a_run_with_no_niceness_named_keeps_the_one_it_started_at() {
    let started = (niceness_of(std::process::id()) + 2).min(19);
    let (out, recorded) = run_niced_recording(2, &["--stages=fmt"], &[]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    assert_eq!(recorded, [started]);
}

#[test]
fn a_niceness_below_the_one_the_gate_starts_at_is_refused_before_any_stage() {
    let started = (niceness_of(std::process::id()) + 1).min(19);
    let named = started - 1;
    if named < 0 {
        return;
    }
    let (out, recorded) = run_niced_recording(
        1,
        &["--stages=fmt"],
        &[("RWV_GATE_NICE", &named.to_string())],
    );
    assert_eq!(out.status.code(), Some(1), "{}", stdout_of(&out));
    assert!(
        stderr_of(&out).contains(&format!(
            "RWV_GATE_NICE={named} is below the niceness the gate starts at, {started}"
        )),
        "{}",
        stderr_of(&out)
    );
    assert!(recorded.is_empty());
}

#[test]
fn a_niceness_that_is_not_one_from_0_to_19_is_refused() {
    let stub = stub_bin_dir();
    let fixture = fixture_repo();
    for named in ["20", "-1", "low", "1.5"] {
        let out = run_ci_local(
            fixture.path(),
            stub.path(),
            &["--stages=fmt"],
            &[("RWV_GATE_NICE", named)],
        );
        assert_eq!(out.status.code(), Some(1), "{named:?}");
        assert!(
            stderr_of(&out).contains("RWV_GATE_NICE must be a niceness from 0 to 19"),
            "{named:?}: {}",
            stderr_of(&out)
        );
        assert!(!stdout_of(&out).contains("STUB_CARGO"), "{named:?}");
    }
}

#[test]
fn a_tmpfs_size_that_is_not_a_size_is_refused_before_any_stage() {
    let stub = stub_bin_dir();
    let fixture = fixture_repo();
    for named in ["lots", "0", "8GB", "-1g", "1.5g", "g"] {
        let out = run_ci_local(
            fixture.path(),
            stub.path(),
            &["--stages=fmt"],
            &[("RWV_GATE_TMPFS", named)],
        );
        assert_eq!(out.status.code(), Some(1), "{named:?}");
        assert!(
            stderr_of(&out).contains("RWV_GATE_TMPFS must be a size such as 8G"),
            "{named:?}: {}",
            stderr_of(&out)
        );
        assert!(!stdout_of(&out).contains("STUB_CARGO"), "{named:?}");
    }
}

/// The slot queue's knobs are refused rather than ignored: a gate told to
/// queue that ran unqueued would be a guess at what its caller meant.
#[test]
fn a_run_naming_a_slot_queue_knob_is_refused_naming_the_niceness() {
    let stub = stub_bin_dir();
    let fixture = fixture_repo();
    for (knob, value) in [
        ("RWV_GATE_SLOTS", "off"),
        ("RWV_GATE_SLOTS", "2"),
        ("RWV_GATE_LANE", "seat"),
        ("RWV_GATE_SLOT_DIR", "/tmp/slots"),
    ] {
        let out = run_ci_local(
            fixture.path(),
            stub.path(),
            &["--stages=fmt"],
            &[(knob, value)],
        );
        assert_eq!(out.status.code(), Some(1), "{knob}={value}");
        let err = stderr_of(&out);
        assert!(
            err.contains(&format!("{knob} is set, but gates are not queued"))
                && err.contains("RWV_GATE_NICE=<n>"),
            "{knob}={value}: {err}"
        );
        assert!(!stdout_of(&out).contains("STUB_CARGO"), "{knob}={value}");
    }
}

/// A stub cargo that logs every call to `calls` beside it, for the runs
/// under `--test-shard`.
struct ShardedSuite {
    dir: tempfile::TempDir,
}

fn sharded_suite() -> ShardedSuite {
    let dir = common::tempdir().expect("tempdir");
    let root = dir.path();
    std::fs::create_dir_all(root.join("bin")).unwrap();
    write_cargo_stub(
        &root.join("bin"),
        format!(
            "#!/bin/sh\nprintf 'STUB_CARGO: %s\\n' \"$*\" >> '{}/calls'\nexit 0\n",
            root.display()
        ),
    );
    common::write_executable(&root.join("bin/rustup"), STUB_RUSTUP);
    ShardedSuite { dir }
}

fn run_shard(suite: &ShardedSuite, shard: &str, extra: &[&str]) -> Output {
    let _ = std::fs::remove_file(suite.dir.path().join("calls"));
    let fixture = fixture_repo();
    let mut args = vec![format!("--test-shard={shard}")];
    args.extend(extra.iter().map(|a| (*a).to_owned()));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run_ci_local(fixture.path(), &suite.dir.path().join("bin"), &args, &[])
}

/// A share is nextest's hash partition, in every stage that runs the suite;
/// the doctests, which nextest does not run, are the first share's.
#[test]
fn a_shard_is_nextests_hash_partition_in_every_suite_stage_and_the_doctests_are_the_first_shares() {
    let suite = sharded_suite();
    for count in [1, 2, 3, 5] {
        let mut doc_runs = 0;
        for index in 1..=count {
            let out = run_shard(
                &suite,
                &format!("{index}/{count}"),
                &["--stages=test,test-ambient-autocrlf"],
            );
            assert!(out.status.success(), "{index}/{count}: {}", stderr_of(&out));
            let calls = std::fs::read_to_string(suite.dir.path().join("calls")).unwrap();
            let runs: Vec<&str> = calls
                .lines()
                .filter_map(|l| l.strip_prefix("STUB_CARGO: "))
                .filter(|l| l.starts_with("nextest run "))
                .collect();
            assert_eq!(runs.len(), 2, "{index}/{count}: {calls}");
            for run in runs {
                assert!(
                    run.ends_with(&format!(" --partition hash:{index}/{count}")),
                    "{index}/{count}: {run}"
                );
            }
            doc_runs += calls.lines().filter(|l| l.ends_with(" --doc")).count();
        }
        assert_eq!(
            doc_runs, 1,
            "N={count}: the doctests run in exactly one shard"
        );
    }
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
        assert!(stdout.contains(" --partition hash:"), "{stdout}");
        assert!(stdout.contains("(ambient core.autocrlf=true"), "{stdout}");
    }
    assert!(
        !stdout_of(&run_shard(&suite, "1/3", &[])).contains("\nAll checks passed.\n"),
        "a shard is never the full gate's terminal line"
    );
}

/// A red fmt, clippy, doc or drift is reported before the suite runs: the
/// lint stages come first, so a red among them ends the gate before any
/// `cargo test`.
#[test]
fn a_red_lint_stage_ends_the_gate_before_the_suite_runs() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    write_cargo_stub(
        stub.path(),
        "#!/bin/sh\nprintf 'STUB_CARGO: %s\\n' \"$*\"\ncase \"$1\" in fmt) exit 1;; esac\nexit 0\n",
    );
    let out = run_ci_local(fixture.path(), stub.path(), &[], &[]);
    assert!(!out.status.success(), "{}", stdout_of(&out));
    let stdout = stdout_of(&out);
    assert!(
        stdout.contains("STUB_CARGO: fmt --all -- --check"),
        "{stdout}"
    );
    assert!(!stdout.contains("STUB_CARGO: nextest"), "{stdout}");
}

/// `--tier=seat` is the lint stages and the suite without the scenario,
/// kill_matrix and tool_matrix binaries, and its terminal line says so.
#[test]
fn the_seat_tier_runs_the_suite_without_the_slow_binaries() {
    let fixture = fixture_repo();
    for area in ["docs", "sync", "scenario", "kill_matrix", "tool_matrix"] {
        let dir = fixture.path().join("tests").join(area);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rs"), "").unwrap();
    }
    let stub = stub_bin_dir();
    let out = run_ci_local(fixture.path(), stub.path(), &["--tier=seat"], &[]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    let suite = stdout
        .lines()
        .find(|line| line.starts_with("STUB_CARGO: nextest run ") && line.contains("--lib"))
        .unwrap_or_else(|| panic!("no suite ran:\n{stdout}"));
    assert!(suite.contains("--test docs"), "{suite}");
    assert!(suite.contains("--test sync"), "{suite}");
    assert!(!suite.contains("--test scenario"), "{suite}");
    assert!(!suite.contains("--test kill_matrix"), "{suite}");
    assert!(!suite.contains("--test tool_matrix"), "{suite}");
    for slow in ["scenario", "kill_matrix", "tool_matrix"] {
        assert!(
            !stdout
                .lines()
                .any(|line| line.starts_with("STUB_CARGO:")
                    && line.contains(&format!("--test {slow}"))),
            "the seat tier ran the {slow} binary:\n{stdout}"
        );
    }
    assert!(
        stdout.trim_end().ends_with(
            "All checks passed (tier: seat; stages: fmt,clippy,jj-build,model-build,doc,drift,no-test-pause,test-inner)."
        ),
        "{stdout}"
    );
}

/// The seat tier runs every test target `cargo test` would, bar the binaries
/// it names as left out: the library, the bins, each `tests/<area>` and each
/// `[[example]]` declared `test = true`.
#[test]
fn the_seat_tier_skips_no_test_target_cargo_test_runs_but_the_ones_it_names() {
    let fixture = fixture_repo();
    for area in ["docs", "sync", "scenario"] {
        let dir = fixture.path().join("tests").join(area);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rs"), "").unwrap();
    }
    std::fs::write(
        fixture.path().join("Cargo.toml"),
        "[[example]]\nname = \"tested-example\"\npath = \"a.rs\"\ntest = true\n\n\
         [[example]]\nname = \"untested-example\"\npath = \"b.rs\"\n\n\
         [[example]]\nname = \"also-tested\"\npath = \"c.rs\"\ntest = true\n",
    )
    .unwrap();
    let stub = stub_bin_dir();
    let out = run_ci_local(fixture.path(), stub.path(), &["--tier=seat"], &[]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    let suite = stdout
        .lines()
        .find(|line| line.starts_with("STUB_CARGO: nextest run ") && line.contains("--lib"))
        .unwrap_or_else(|| panic!("no suite ran:\n{stdout}"));
    assert!(suite.contains("--bins"), "{suite}");
    assert!(suite.contains("--example tested-example"), "{suite}");
    assert!(suite.contains("--example also-tested"), "{suite}");
    assert!(!suite.contains("untested-example"), "{suite}");
}

/// A binary the seat tier leaves out is one that exists: a stale name in the
/// script's list would silently shrink nothing and mislead whoever reads it.
#[test]
fn every_binary_the_seat_tier_leaves_out_is_a_test_binary() {
    let script = std::fs::read_to_string(ci_local_sh()).unwrap();
    let line = script
        .lines()
        .find(|line| line.starts_with("TEST_INNER_EXCLUDED_BINARIES=("))
        .expect("the script lists the binaries the seat tier excludes");
    let names: Vec<&str> = line
        .trim_start_matches("TEST_INNER_EXCLUDED_BINARIES=(")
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
    assert!(!stdout.contains("STUB_CARGO: nextest"), "{stdout}");
    assert_eq!(
        stdout.trim_end().lines().last().unwrap_or(""),
        format!(
            "All checks passed (tier: fixup; the suite result of {parent} is reused, not rerun; \
             stages: fmt,clippy,jj-build,model-build,doc,drift)."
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

/// A file whose presence holds the stub `cargo` before it runs anything; the
/// stub marks `<file>.started` when it begins to wait. Dropping the guard lets
/// every held run go, so a failing test leaves no run behind.
struct Hold(PathBuf);

impl Hold {
    fn new(dir: &Path) -> Self {
        let path = dir.join("hold");
        std::fs::write(&path, "").unwrap();
        Hold(path)
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Stamps the name a watcher gives its run only once the held stub `cargo`
/// has started, and a moment after: a held run reaches its stage before its
/// lock names it, long enough before that a second run started in between
/// reads the lock unnamed.
const STUB_DATE_AFTER_HELD_CARGO: &str = "#!/bin/sh\n\
if [ -n \"${CI_LOCAL_TEST_HOLD_FILE:-}\" ]; then\n\
    while [ -e \"$CI_LOCAL_TEST_HOLD_FILE\" ] && [ ! -e \"$CI_LOCAL_TEST_HOLD_FILE.started\" ]; do sleep 0.01; done\n\
    sleep 0.2\n\
fi\n\
echo '2000-01-01 00:00:00'\n";

fn wait_until_named(child: &mut std::process::Child, run_lock: &Path) {
    common::waiting::wait_until_ready(
        child,
        std::time::Duration::from_secs(60),
        &format!("the first run named itself in {}", run_lock.display()),
        || std::fs::read_to_string(run_lock).is_ok_and(|name| name.contains(", running ")),
        common::waiting::piped_output,
    );
}

/// Returns once the lock on the run's target directory names the run: a
/// second run reads its refusal from that name.
fn start_held_run(fixture: &Path, stubs: &Path, hold: &Hold) -> std::process::Child {
    write_stub(stubs, "date", STUB_DATE_AFTER_HELD_CARGO);
    let mut child = script_command(
        &ci_local_sh(),
        fixture,
        stubs,
        &["--stages=fmt"],
        &[("CI_LOCAL_TEST_HOLD_FILE", hold.0.to_str().unwrap())],
    )
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .spawn()
    .expect("ci-local.sh should start");
    wait_until_named(&mut child, &fixture.join("target/.rwv-gate-run"));
    child
}

/// Two runs on one target directory: the second refuses while the first holds
/// it, naming the first's pid and running nothing, and runs once the first
/// has finished.
#[test]
fn a_second_run_on_a_held_target_directory_refuses_naming_the_first() {
    let fixture = fixture_repo();
    let stubs = stub_bin_dir();
    let scratch = common::tempdir().unwrap();
    let hold = Hold::new(scratch.path());
    let first = start_held_run(fixture.path(), stubs.path(), &hold);

    let second = run_ci_local(fixture.path(), stubs.path(), &["--stages=fmt"], &[]);

    assert_eq!(second.status.code(), Some(1), "{}", stderr_of(&second));
    let said = stderr_of(&second);
    assert!(
        common::says(
            &said,
            &format!(
                "another run holds {}",
                fixture.path().join("target").display()
            )
        ) && said.contains(&format!("pid {}", first.id())),
        "{said}"
    );
    assert!(
        !stdout_of(&second).contains("STUB_CARGO"),
        "{}",
        stdout_of(&second)
    );
    drop(hold);
    let first = first.wait_with_output().unwrap();
    assert!(first.status.success(), "{}", stderr_of(&first));
    let third = run_ci_local(fixture.path(), stubs.path(), &["--stages=fmt"], &[]);
    assert!(third.status.success(), "{}", stderr_of(&third));
}

/// A watcher killed outright leaves its run holding the target directory: a
/// second run refuses while that run lives, naming its group, and goes ahead
/// once it is gone.
#[test]
fn a_run_whose_watcher_is_killed_holds_its_target_directory_until_it_ends() {
    let fixture = fixture_repo();
    let stubs = stub_bin_dir();
    let scratch = common::tempdir().unwrap();
    let hold = Hold::new(scratch.path());
    let mut first = start_held_run(fixture.path(), stubs.path(), &hold);

    first.kill().unwrap();
    first.wait().unwrap();
    let second = run_ci_local(fixture.path(), stubs.path(), &["--stages=fmt"], &[]);

    assert_eq!(second.status.code(), Some(1), "{}", stderr_of(&second));
    let said = stderr_of(&second);
    let group = said
        .split("its run group ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_else(|| panic!("the refusal names no run group: {said}"))
        .to_owned();
    assert!(said.contains(&format!("kill -TERM -- -{group}")), "{said}");
    let group = nix::unistd::Pid::from_raw(group.parse().expect("a run group is a pid"));
    nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while nix::sys::signal::killpg(group, None).is_ok() {
        assert!(
            std::time::Instant::now() < deadline,
            "run group {group} outlived SIGKILL"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let next = run_ci_local(fixture.path(), stubs.path(), &["--stages=fmt"], &[]);
    assert!(next.status.success(), "{}", stderr_of(&next));
}

/// Tries a write under the caller's home directory beside the checkout and one in the checkout,
/// and prints what each did.
const STUB_CARGO_WRITING_HOME: &str = "#!/bin/sh\n\
printf 'STUB_CARGO: %s\\n' \"$*\"\n\
echo \"suite uid: $(id -u)\"\n\
touch \"$CI_LOCAL_TEST_REAL_HOME/escaped\" 2>&1 && echo 'home write: landed'\n\
touch \"$PWD/inside\" 2>&1 && echo 'checkout write: landed'\n\
exit 0\n";

/// Whether this host can make the namespaces the gate isolates the suite in:
/// a user namespace that maps the user to root, with a mount namespace, and a
/// nested one that maps the user back to its own uid.
fn host_makes_the_gate_namespace() -> bool {
    common::cleared_env::command("sh")
        .args([
            "-c",
            "unshare -Ur -m -- unshare -U --map-user=\"$(id -u)\" --map-group=\"$(id -g)\" -- true",
        ])
        .output()
        .is_ok_and(|out| out.status.success())
}

/// [`host_makes_the_gate_namespace`] with the pid namespace the gate adds
/// around a stage.
fn host_makes_the_gate_pid_namespace() -> bool {
    common::cleared_env::command("sh")
        .args([
            "-c",
            "unshare -Ur -m --pid --fork --kill-child --mount-proc -- true",
        ])
        .output()
        .is_ok_and(|out| out.status.success())
}

struct HomeWriteRun {
    out: Output,
    home: tempfile::TempDir,
    checkout: PathBuf,
}

fn run_writing_home(stubs: &Path) -> HomeWriteRun {
    let home = common::tempdir().expect("tempdir");
    let checkout = home.path().join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    write_cargo_stub(stubs, STUB_CARGO_WRITING_HOME);
    let handed = common::tempdir().expect("tempdir");
    let out = run_ci_local(
        &checkout,
        stubs,
        &["--stages=no-test-pause,test-inner"],
        &[
            ("HOME", home.path().to_str().unwrap()),
            ("CI_LOCAL_TEST_REAL_HOME", home.path().to_str().unwrap()),
            ("TMPDIR", handed.path().to_str().unwrap()),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ],
    );
    HomeWriteRun {
        out,
        home,
        checkout,
    }
}

/// Where the host makes the namespace, a suite stage's write under `$HOME`
/// fails as a read-only file system and never lands, while its write in the
/// checkout lands as the user's own file. Where it does not, the run says so
/// and the write lands as it would without the gate.
#[test]
fn a_suite_stage_cannot_write_the_home_directory_outside_the_checkout() {
    let stubs = common::tempdir().expect("tempdir");
    let run = run_writing_home(stubs.path());
    let (stdout, stderr) = (stdout_of(&run.out), stderr_of(&run.out));
    assert!(run.out.status.success(), "{stdout}\n{stderr}");
    assert_eq!(stdout.matches("STUB_CARGO: nextest").count(), 2, "{stdout}");
    if !host_makes_the_gate_namespace() {
        assert!(stderr.contains("NOTICE: gate isolation is off"), "{stderr}");
        assert!(run.home.path().join("escaped").exists(), "{stdout}");
        return;
    }
    assert!(
        stdout.contains("gate isolation: the suite runs with "),
        "{stdout}\n{stderr}"
    );
    assert_eq!(
        stdout.matches("Read-only file system").count(),
        2,
        "every suite stage's home write must fail read-only: {stdout}"
    );
    assert!(!stdout.contains("home write: landed"), "{stdout}");
    assert!(
        !run.home.path().join("escaped").exists(),
        "a suite stage wrote the home directory: {stdout}"
    );
    assert_eq!(
        stdout.matches("checkout write: landed").count(),
        2,
        "{stdout}"
    );
    assert_eq!(
        stdout
            .matches(&format!("suite uid: {}\n", nix::unistd::getuid()))
            .count(),
        2,
        "the suite must run as the user's own uid, not as root in the namespace: {stdout}"
    );
    let owner = std::os::unix::fs::MetadataExt::uid(
        &std::fs::metadata(run.checkout.join("inside")).unwrap(),
    );
    assert_eq!(owner, nix::unistd::getuid().as_raw());
}

/// A host that refuses the namespace runs the suite stages as before, with
/// one line saying isolation is off and the refusal that turned it off.
#[test]
fn a_host_that_refuses_the_namespace_runs_the_suite_and_says_why_once() {
    let stubs = stub_bin_dir();
    let run = run_writing_home(stubs.path());
    let (stdout, stderr) = (stdout_of(&run.out), stderr_of(&run.out));
    assert!(run.out.status.success(), "{stdout}\n{stderr}");
    let notices: Vec<&str> = stderr
        .lines()
        .filter(|line| line.starts_with("NOTICE: gate isolation is off"))
        .collect();
    assert_eq!(notices.len(), 1, "{stderr}");
    let refusal = if cfg!(target_os = "linux") {
        "unshare failed: Operation not permitted"
    } else {
        "mount namespaces are Linux's"
    };
    assert!(notices[0].contains(refusal), "{stderr}");
    assert!(
        !stdout.contains("gate isolation: the suite runs"),
        "{stdout}"
    );
    assert_eq!(stdout.matches("home write: landed").count(), 2, "{stdout}");
    assert!(run.home.path().join("escaped").exists());
}

/// Inside the namespace a compile goes through the host's cache server while
/// one answers, and runs the compiler itself when none does: it never starts
/// a server there, where the server would keep the read-only home directory
/// while serving every seat.
#[test]
fn a_compile_inside_the_namespace_never_starts_a_cache_server() {
    let home = common::tempdir().expect("tempdir");
    let checkout = home.path().join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    let log = checkout.join("server-log");
    let stubs = common::tempdir().expect("tempdir");
    write_cargo_stub(
        stubs.path(),
        "#!/bin/sh\n\"$RUSTC_WRAPPER\" fake-rustc -V\n",
    );
    common::write_executable(
        &stubs.path().join("fake-rustc"),
        "#!/bin/sh\necho DIRECT_COMPILE\n",
    );
    write_stub(
        stubs.path(),
        "sccache",
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$CI_LOCAL_TEST_SERVER_LOG\"\n",
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let live_port = listener.local_addr().unwrap().port().to_string();
    let closed_port = {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        probe.local_addr().unwrap().port().to_string()
    };
    let run = |port: &str| {
        let _ = std::fs::remove_file(&log);
        let handed = common::tempdir().expect("tempdir");
        let mut cmd = script_command(
            &ci_local_sh(),
            &checkout,
            stubs.path(),
            &["--stages=no-test-pause"],
            &[
                ("HOME", home.path().to_str().unwrap()),
                ("TMPDIR", handed.path().to_str().unwrap()),
                ("RUSTC_WRAPPER", "sccache"),
                ("SCCACHE_SERVER_PORT", port),
                ("CI_LOCAL_TEST_SERVER_LOG", log.to_str().unwrap()),
                ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ],
        );
        cmd.env_remove("SCCACHE_SERVER_UDS");
        let out = cmd.output().expect("ci-local.sh should run");
        assert!(out.status.success(), "{}", stderr_of(&out));
        let logged = std::fs::read_to_string(&log).unwrap_or_default();
        (out, logged)
    };
    if !host_makes_the_gate_namespace() {
        let (out, _) = run(&closed_port);
        assert!(
            stderr_of(&out).contains("NOTICE: gate isolation is off"),
            "{}",
            stderr_of(&out)
        );
        return;
    }

    let (out, logged) = run(&closed_port);
    assert!(
        stdout_of(&out).contains("gate isolation: the suite runs with "),
        "{}",
        stdout_of(&out)
    );
    assert_eq!(
        logged, "--start-server\n",
        "only the gate, outside the namespace, may start the server"
    );
    assert!(
        stdout_of(&out).contains("DIRECT_COMPILE"),
        "{}",
        stdout_of(&out)
    );

    let (out, logged) = run(&live_port);
    assert_eq!(
        logged,
        "--start-server\nfake-rustc -V\n",
        "a compile must reach the answering server: {}",
        stdout_of(&out)
    );
    drop(listener);
}

/// What a test stage's command sees of the environment is the gate's
/// allowlist, not the caller's: a git or XDG variable set where the gate was
/// started does not reach it, whether or not the namespace is on.
#[test]
fn a_variable_the_gate_was_started_with_does_not_reach_a_test_stage() {
    const PRINTS_ITS_ENV: &str = "#!/bin/sh\n\
printf 'STUB_CARGO: %s\\n' \"$*\"\n\
env | sed 's/^/SEEN: /'\n\
printf 'GIT_IDENTITY: %s <%s>\\n' \"$(git config user.name)\" \"$(git config user.email)\"\n";
    for refused in [true, false] {
        let stubs = if refused {
            stub_bin_dir()
        } else {
            common::tempdir().expect("tempdir")
        };
        write_cargo_stub(stubs.path(), PRINTS_ITS_ENV);
        let home = common::tempdir().expect("tempdir");
        let checkout = home.path().join("checkout");
        std::fs::create_dir(&checkout).unwrap();
        let handed = common::tempdir().expect("tempdir");
        let out = run_ci_local(
            &checkout,
            stubs.path(),
            &["--stages=no-test-pause"],
            &[
                ("HOME", home.path().to_str().unwrap()),
                ("TMPDIR", handed.path().to_str().unwrap()),
                ("GIT_CONFIG_NOSYSTEM", "1"),
                ("XDG_CONFIG_HOME", "/caller/xdg"),
                ("GIT_AUTHOR_NAME", "Caller Identity"),
            ],
        );
        let stdout = stdout_of(&out);
        assert!(out.status.success(), "{stdout}\n{}", stderr_of(&out));
        let seen: Vec<&str> = stdout
            .lines()
            .filter_map(|l| l.strip_prefix("SEEN: "))
            .collect();
        assert!(
            seen.iter().any(|v| v.starts_with("TMPDIR=")),
            "the stage must still see the allowlist (refused: {refused})"
        );
        let value = |name: &str| {
            seen.iter()
                .find_map(|v| v.strip_prefix(&format!("{name}=")[..]))
                .unwrap_or_else(|| panic!("{name} is unset in the stage (refused: {refused})"))
                .to_owned()
        };
        let gate_home = PathBuf::from(value("HOME"));
        assert_eq!(gate_home.file_name().unwrap(), "home");
        assert!(
            gate_home.parent().and_then(Path::parent) == Some(handed.path()),
            "HOME must be a fresh directory in the stage's temp dir, not {} (refused: {refused})",
            gate_home.display()
        );
        assert_eq!(
            PathBuf::from(value("XDG_CONFIG_HOME")),
            gate_home.join(".config")
        );
        assert!(
            stdout.contains("GIT_IDENTITY: rwv test <test@rwv.invalid>\n"),
            "git in the stage must see the gate's identity (refused: {refused}): {}",
            stdout
                .lines()
                .filter(|l| l.starts_with("GIT_IDENTITY"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert!(
            !gate_home.exists(),
            "the stage's HOME must go with its temp dir"
        );
        for leaked in [
            "GIT_CONFIG_NOSYSTEM=",
            "XDG_CONFIG_HOME=/caller",
            "GIT_AUTHOR_NAME=",
        ] {
            let reached: Vec<&&str> = seen.iter().filter(|v| v.starts_with(leaked)).collect();
            assert!(
                reached.is_empty(),
                "the caller's {reached:?} reached the stage (refused: {refused})"
            );
        }
    }
}

/// A fixture whose `main` holds a docs-readers list, checked out on `feature`.
fn docs_tier_fixture() -> tempfile::TempDir {
    let fixture = fixture_repo();
    let root = fixture.path();
    std::fs::create_dir_all(root.join("tests")).unwrap();
    std::fs::write(
        root.join("tests/docs-readers.tsv"),
        "# Generated by scripts/docs-readers.sh; do not edit.\n\
         lib\tprime::tests::\n\
         sync\tbackup_restore_test::\n\
         sync\tland_json_test::\n",
    )
    .unwrap();
    common::git_in(root, &["add", "-A"]);
    common::git_in(root, &["commit", "-q", "-m", "readers"]);
    common::git_in(root, &["checkout", "-q", "-b", "feature"]);
    fixture
}

fn commit_file(root: &Path, path: &str) {
    let file = root.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "changed\n").unwrap();
    common::git_in(root, &["add", "-A"]);
    common::git_in(root, &["commit", "-q", "-m", path]);
}

/// `--tier=docs` on a change under docs/ runs drift, the docs binary whole and
/// each listed module by its binary, and no lint, doc or model stage.
#[test]
fn the_docs_tier_runs_drift_the_docs_binary_and_the_listed_readers() {
    let fixture = docs_tier_fixture();
    commit_file(fixture.path(), "docs/how-to/page.md");
    commit_file(
        fixture.path(),
        "docs/reference/explain/templates/sync.md.tmpl",
    );
    let base = common::git_in(fixture.path(), &["rev-parse", "main"]);
    let stub = stub_bin_dir();
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--tier=docs", "--base=main"],
        &[],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    let runs: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("STUB_CARGO: "))
        .filter(|args| !args.starts_with("metadata"))
        .collect();
    assert_eq!(
        runs,
        [
            "run --release --features test-pause --quiet --example generate-explain",
            "nextest run --config-file .config/nextest.toml --release --no-fail-fast --features test-pause --test docs",
            "nextest run --config-file .config/nextest.toml --release --no-fail-fast --features test-pause --lib prime::tests::",
            "nextest run --config-file .config/nextest.toml --release --no-fail-fast --features test-pause --test sync backup_restore_test:: land_json_test::",
        ],
        "{stdout}"
    );
    assert_eq!(
        stdout.trim_end().lines().last().unwrap_or(""),
        format!(
            "All checks passed (tier: docs; only docs/ differs from {base}; stages: drift,test-docs)."
        ),
        "{stdout}"
    );
}

/// The docs tier must not pass a change outside docs/: committed, staged,
/// unstaged or untracked, a path elsewhere refuses the run before any stage,
/// naming the path and the seat tier.
#[test]
fn the_docs_tier_refuses_a_change_outside_docs_before_any_stage() {
    type Change = fn(&Path);
    let changes: [(&str, Change); 5] = [
        ("src/sync.rs", |root| commit_file(root, "src/sync.rs")),
        ("src/explain.rs", |root| {
            commit_file(root, "docs/page.md");
            commit_file(root, "src/explain.rs");
        }),
        ("tests/docs-readers.tsv", |root| {
            std::fs::write(root.join("tests/docs-readers.tsv"), "").unwrap();
        }),
        ("Cargo.toml", |root| {
            std::fs::write(root.join("Cargo.toml"), "").unwrap();
            common::git_in(root, &["add", "Cargo.toml"]);
        }),
        ("scripts/new.sh", |root| {
            std::fs::create_dir_all(root.join("scripts")).unwrap();
            std::fs::write(root.join("scripts/new.sh"), "").unwrap();
        }),
    ];
    let stub = stub_bin_dir();
    for (path, change) in changes {
        let fixture = docs_tier_fixture();
        change(fixture.path());
        let out = run_ci_local(
            fixture.path(),
            stub.path(),
            &["--tier=docs", "--base=main"],
            &[],
        );
        let stderr = stderr_of(&out);
        assert_eq!(out.status.code(), Some(1), "{path}: {stderr}");
        assert!(stderr.contains(&format!("  {path}\n")), "{path}: {stderr}");
        assert!(stderr.contains("run --tier=seat"), "{path}: {stderr}");
        assert!(
            !stdout_of(&out).contains("==> "),
            "{path}: a stage ran:\n{}",
            stdout_of(&out)
        );
    }
}

/// The docs tier names the branch it checks against, and `--base` means
/// nothing to any other run.
#[test]
fn the_docs_tier_needs_a_base_and_no_other_run_takes_one() {
    let fixture = docs_tier_fixture();
    let stub = stub_bin_dir();
    for args in [
        vec!["--tier=docs"],
        vec!["--tier=docs", "--base=no-such-branch"],
        vec!["--tier=seat", "--base=main"],
        vec!["--base=main"],
    ] {
        let out = run_ci_local(fixture.path(), stub.path(), &args, &[]);
        assert!(!out.status.success(), "{args:?} should be refused");
        assert!(
            !stdout_of(&out).contains("==> "),
            "{args:?}: {}",
            stdout_of(&out)
        );
    }
}

/// A red reader module fails the stage, and every listed module still runs.
#[test]
fn a_red_docs_reader_fails_the_docs_tier_after_every_module_runs() {
    let fixture = docs_tier_fixture();
    commit_file(fixture.path(), "docs/page.md");
    let stub = stub_bin_dir();
    write_cargo_stub(
        stub.path(),
        "#!/bin/sh\nprintf 'STUB_CARGO: %s\\n' \"$*\"\ncase \" $* \" in *\" --lib \"*) exit 101;; esac\nexit 0\n",
    );
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--tier=docs", "--base=main"],
        &[],
    );
    assert_eq!(out.status.code(), Some(101), "{}", stdout_of(&out));
    assert!(
        stdout_of(&out).contains("--test sync backup_restore_test:: land_json_test::"),
        "{}",
        stdout_of(&out)
    );
}

/// The release tier and the named stage check the readers list; nothing else
/// runs that check.
#[test]
fn only_the_named_stage_and_the_release_tier_check_the_docs_readers() {
    let stub = stub_bin_dir();
    for (args, runs) in [
        (vec![], false),
        (vec!["--tier=seat"], false),
        (vec!["--tier=release"], true),
        (vec!["--stages=docs-readers"], true),
    ] {
        let fixture = fixture_repo();
        let (_scripts, ci_local) = ci_local_beside_a_stub_floor_script();
        let out = run_script(&ci_local, fixture.path(), stub.path(), &args, &[]);
        assert!(out.status.success(), "{args:?}: {}", stderr_of(&out));
        assert_eq!(
            stdout_of(&out).contains("STUB_DOCS_READERS: --check"),
            runs,
            "{args:?}: {}",
            stdout_of(&out)
        );
    }
    let fixture = fixture_repo();
    let (_scripts, ci_local) = ci_local_beside_a_stub_floor_script();
    let out = run_script(
        &ci_local,
        fixture.path(),
        stub.path(),
        &["--stages=docs-readers"],
        &[("CI_LOCAL_TEST_DOCS_READERS_EXIT", "1")],
    );
    assert!(!out.status.success(), "{}", stdout_of(&out));
}

/// Every line of the committed readers list names a binary the suite builds
/// and one the seat tier runs.
#[test]
fn every_docs_reader_names_a_seat_tier_binary() {
    let list = std::fs::read_to_string(repo_root().join("tests/docs-readers.tsv")).unwrap();
    let mut lines = 0;
    for line in list.lines().filter(|line| !line.starts_with('#')) {
        let (binary, module) = line.split_once('\t').expect("<binary>\\t<module>");
        assert!(module.ends_with("::"), "{line}");
        assert!(
            binary == "lib"
                || repo_root()
                    .join("tests")
                    .join(binary)
                    .join("main.rs")
                    .is_file(),
            "{binary} is not a test binary"
        );
        assert!(
            !["docs", "scenario", "kill_matrix", "tool_matrix"].contains(&binary),
            "{line}"
        );
        lines += 1;
    }
    assert!(lines > 0, "the readers list is empty");
}

/// The lines a `--kinds` run accounts for its kinds with, in the order printed.
fn kind_lines(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .filter(|line| {
            ["passed-kind: ", "failed-kind: ", "unrun-kind: "]
                .iter()
                .any(|prefix| line.starts_with(prefix))
        })
        .collect()
}

#[test]
fn kinds_run_each_named_kind_once_and_name_each_on_a_line_of_its_own() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(fixture.path(), stub.path(), &["--kinds=drift,fmt,fmt"], &[]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert_eq!(
        kind_lines(&stdout),
        ["passed-kind: drift", "passed-kind: fmt"],
        "{stdout}"
    );
    assert_eq!(
        stdout.matches("STUB_CARGO: fmt --all -- --check").count(),
        1,
        "{stdout}"
    );
    assert_eq!(
        stdout
            .matches("STUB_CARGO: run --release --features test-pause --quiet --example generate-explain")
            .count(),
        1,
        "{stdout}"
    );
    assert_eq!(stdout.matches("All checks passed").count(), 1, "{stdout}");
    assert_eq!(
        stdout.trim_end().lines().last().unwrap_or(""),
        "All checks passed (kinds: drift,fmt).",
        "{stdout}"
    );
}

#[test]
fn the_suite_kinds_run_the_suite_through_their_profiles_and_stages() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--kinds=e2e,unit,contract,autocrlf,doctest,no-test-pause"],
        &[],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    let suite_runs: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("STUB_CARGO: nextest run "))
        .collect();
    assert_eq!(
        suite_runs,
        [
            "--config-file .config/nextest.toml --profile kind-e2e --release --no-fail-fast --features test-pause",
            "--config-file .config/nextest.toml --profile kind-unit --release --no-fail-fast --features test-pause",
            "--config-file .config/nextest.toml --profile kind-contract --release --no-fail-fast --features test-pause",
            "--config-file .config/nextest.toml --release --no-fail-fast --features test-pause",
            "--config-file .config/nextest.toml --no-fail-fast --test test_pause_build --run-ignored all",
        ],
        "{stdout}"
    );
    assert_eq!(
        stdout
            .matches("STUB_CARGO: test --release --no-fail-fast --features test-pause --doc")
            .count(),
        1,
        "{stdout}"
    );
    assert!(stdout.contains(AMBIENT_AUTOCRLF_HEADER), "{stdout}");
    assert!(stdout.contains(NO_TEST_PAUSE_HEADER), "{stdout}");
    assert_eq!(
        kind_lines(&stdout),
        [
            "passed-kind: e2e",
            "passed-kind: unit",
            "passed-kind: contract",
            "passed-kind: autocrlf",
            "passed-kind: doctest",
            "passed-kind: no-test-pause"
        ],
        "{stdout}"
    );
}

/// Each kind is a profile `.config/nextest.toml` declares, writing its JUnit.
#[test]
fn every_suite_kind_is_a_nextest_profile() {
    let config = std::fs::read_to_string(repo_root().join(".config/nextest.toml")).unwrap();
    for kind in ["unit", "contract", "e2e"] {
        assert!(
            config.contains(&format!("\n[profile.kind-{kind}]\n")),
            "no kind-{kind} profile"
        );
        assert!(
            config.contains(&format!(
                "\n[profile.kind-{kind}.junit]\npath = \"junit.xml\"\n"
            )),
            "kind-{kind} writes no JUnit"
        );
    }
}

#[test]
fn a_deselection_leaves_its_tests_out_of_the_suite_kinds_alone() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let filterset =
        "binary_id(=repoweave) & test(=a::b) | binary_id(=repoweave::sync) & test(=c::d)";
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &[
            "--kinds=fmt,unit,contract,e2e",
            &format!("--deselect={filterset}"),
        ],
        &[],
    );
    assert!(out.status.success(), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    let suite_runs: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("STUB_CARGO: nextest run "))
        .collect();
    let left_out = format!("-E not ({filterset})");
    assert_eq!(
        suite_runs,
        ["unit", "contract", "e2e"].map(|kind| format!(
            "--config-file .config/nextest.toml --profile kind-{kind} --release --no-fail-fast --features test-pause {left_out}"
        )),
        "{stdout}"
    );
    assert_eq!(
        stdout.matches("STUB_CARGO: fmt --all -- --check").count(),
        1,
        "{stdout}"
    );
    assert_eq!(
        kind_lines(&stdout),
        [
            "passed-kind: fmt",
            "passed-kind: unit",
            "passed-kind: contract",
            "passed-kind: e2e"
        ],
        "{stdout}"
    );
}

#[test]
fn a_deselection_is_refused_without_kinds_or_stages_and_when_empty() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    for (args, refusal) in [
        (
            &["--deselect=test(=a)"][..],
            "--deselect is for --kinds and --stages only",
        ),
        (
            &["--tier=seat", "--deselect=test(=a)"][..],
            "--deselect is for --kinds and --stages only",
        ),
        (
            &["--kinds=unit", "--deselect="][..],
            "--deselect names no filterset",
        ),
    ] {
        let out = run_ci_local(fixture.path(), stub.path(), args, &[]);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(
            stderr_of(&out).contains(refusal),
            "{args:?}: {}",
            stderr_of(&out)
        );
        assert!(
            !stdout_of(&out).contains("STUB_CARGO:"),
            "{args:?}: {}",
            stdout_of(&out)
        );
    }
}

#[test]
fn a_red_kind_is_a_failed_kind_line_and_the_kinds_after_it_still_run() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    write_cargo_stub(
        stub.path(),
        "#!/bin/sh\nprintf 'STUB_CARGO: %s\\n' \"$*\"\n[ \"$1\" = fmt ] && exit 1\nexit 0\n",
    );
    let out = run_ci_local(fixture.path(), stub.path(), &["--kinds=fmt,drift"], &[]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout_of(&out));
    let stdout = stdout_of(&out);
    assert_eq!(
        kind_lines(&stdout),
        ["failed-kind: fmt", "passed-kind: drift"],
        "{stdout}"
    );
    assert!(!stdout.contains("All checks passed"), "{stdout}");
}

#[test]
fn a_run_killed_after_its_first_kind_still_shows_that_kinds_line() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    write_cargo_stub(
        stub.path(),
        "#!/bin/sh\n[ \"$1\" = clippy ] && kill -KILL \"$RWV_GATE_WATCHED\"\nexit 0\n",
    );
    let out = run_ci_local(fixture.path(), stub.path(), &["--kinds=fmt,clippy"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.lines().any(|line| line == "passed-kind: fmt"),
        "{stderr}"
    );
    assert!(!stdout_of(&out).contains("passed-kind: fmt"));
}

#[test]
fn a_kind_whose_stage_was_ended_by_a_signal_is_an_unrun_kind_not_a_red_one() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    write_cargo_stub(
        stub.path(),
        "#!/bin/sh\nprintf 'STUB_CARGO: %s\\n' \"$*\"\n[ \"$1\" = fmt ] && kill -TERM $$\nexit 0\n",
    );
    let out = run_ci_local(fixture.path(), stub.path(), &["--kinds=fmt,drift"], &[]);
    let stdout = stdout_of(&out);
    assert_eq!(
        kind_lines(&stdout),
        ["unrun-kind: fmt ended by hand", "passed-kind: drift"],
        "{stdout}"
    );
}

#[test]
fn a_red_cheap_kind_holds_back_e2e_and_autocrlf_as_unrun_kinds() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    write_cargo_stub(
        stub.path(),
        "#!/bin/sh\nprintf 'STUB_CARGO: %s\\n' \"$*\"\n[ \"$1\" = fmt ] && exit 1\nexit 0\n",
    );
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--kinds=fmt,drift,e2e,autocrlf"],
        &[],
    );
    assert_eq!(out.status.code(), Some(1), "{}", stdout_of(&out));
    let stdout = stdout_of(&out);
    assert_eq!(
        kind_lines(&stdout),
        [
            "failed-kind: fmt",
            "passed-kind: drift",
            "unrun-kind: e2e not started: the cheaper kind fmt is red",
            "unrun-kind: autocrlf not started: the cheaper kind fmt is red",
        ],
        "{stdout}"
    );
}

/// A red cheap kind holds back only the dear kinds named after it.
#[test]
fn kinds_run_in_the_order_given_so_a_red_cheap_kind_holds_back_only_what_follows_it() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    write_cargo_stub(
        stub.path(),
        "#!/bin/sh\nprintf 'STUB_CARGO: %s\\n' \"$*\"\n[ \"$1\" = fmt ] && exit 1\nexit 0\n",
    );
    let e2e_run = "STUB_CARGO: nextest run --config-file .config/nextest.toml --profile kind-e2e";

    let out = run_ci_local(fixture.path(), stub.path(), &["--kinds=e2e,fmt"], &[]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout_of(&out));
    let stdout = stdout_of(&out);
    assert_eq!(
        kind_lines(&stdout),
        ["passed-kind: e2e", "failed-kind: fmt"],
        "{stdout}"
    );
    let e2e_at = stdout.find(e2e_run).expect("e2e ran");
    let fmt_at = stdout
        .find("STUB_CARGO: fmt --all -- --check")
        .expect("fmt ran");
    assert!(
        e2e_at < fmt_at,
        "e2e, named first, ran after fmt:\n{stdout}"
    );

    let out = run_ci_local(fixture.path(), stub.path(), &["--kinds=fmt,e2e"], &[]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout_of(&out));
    let stdout = stdout_of(&out);
    assert_eq!(
        kind_lines(&stdout),
        [
            "failed-kind: fmt",
            "unrun-kind: e2e not started: the cheaper kind fmt is red",
        ],
        "{stdout}"
    );
    assert!(!stdout.contains(e2e_run), "{stdout}");
}

/// A target the host lacks is the gate's own fault, not a red: no check ran.
#[test]
fn a_cross_check_whose_target_is_missing_is_an_unrun_kind() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--kinds=windows,apple"],
        &NO_WINDOWS_TARGET,
    );
    assert!(!out.status.success(), "{}", stdout_of(&out));
    let stdout = stdout_of(&out);
    assert_eq!(
        kind_lines(&stdout),
        [
            "unrun-kind: windows x86_64-pc-windows-msvc not installed — rustup target add x86_64-pc-windows-msvc; x86_64-pc-windows-gnu not installed — rustup target add x86_64-pc-windows-gnu",
            "passed-kind: apple",
        ],
        "{stdout}"
    );
    assert!(!stdout.contains("All checks passed"), "{stdout}");
}

/// The windows kind checks two builds, each for a target of its own. One that
/// ran and is red is a red kind though the other could not run; one that could
/// not run leaves the kind unrun though the other passed.
#[test]
fn the_windows_kind_is_red_or_unrun_for_either_of_its_builds() {
    let stub = stub_bin_dir();
    write_cargo_stub(
        stub.path(),
        "#!/bin/sh\nprintf 'STUB_CARGO: %s\\n' \"$*\"\ncase \"$*\" in *jj-engine*) exit 1;; esac\nexit 0\n",
    );
    let fixture = fixture_repo();
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--kinds=windows"],
        &[("CI_LOCAL_TEST_WINDOWS_TARGET_INSTALLED", "0")],
    );
    let stdout = stdout_of(&out);
    assert_eq!(kind_lines(&stdout), ["failed-kind: windows"], "{stdout}");

    let fixture = fixture_repo();
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--kinds=windows"],
        &[("CI_LOCAL_TEST_WINDOWS_GNU_TARGET_INSTALLED", "0")],
    );
    let stdout = stdout_of(&out);
    assert!(
        stdout
            .contains("STUB_CARGO: clippy --locked --all-targets --target x86_64-pc-windows-msvc"),
        "{stdout}"
    );
    assert_eq!(
        kind_lines(&stdout),
        ["unrun-kind: windows x86_64-pc-windows-gnu not installed — rustup target add x86_64-pc-windows-gnu"],
        "{stdout}"
    );
}

/// What only the jj build compiles is linted by a kind of its own, so an error
/// there names that kind and leaves clippy's green.
#[test]
fn an_error_the_jj_build_alone_has_is_a_red_jj_build_kind() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    write_cargo_stub(
        stub.path(),
        "#!/bin/sh\nprintf 'STUB_CARGO: %s\\n' \"$*\"\ncase \"$*\" in *jj-engine*) exit 1;; esac\nexit 0\n",
    );
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--kinds=clippy,jj-build,e2e"],
        &[],
    );
    assert_eq!(out.status.code(), Some(1), "{}", stdout_of(&out));
    let stdout = stdout_of(&out);
    assert_eq!(
        kind_lines(&stdout),
        [
            "passed-kind: clippy",
            "failed-kind: jj-build",
            "unrun-kind: e2e not started: the cheaper kind jj-build is red",
        ],
        "{stdout}"
    );
}

/// A program the suite starts that is missing stops the run before any suite
/// stage, with the check's own words.
#[test]
fn a_run_with_a_program_the_suite_starts_missing_runs_no_stage() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let (scripts, ci_local) = ci_local_beside_a_stub_floor_script();
    common::write_executable(
        &scripts.path().join("scripts/check-tools.sh"),
        "#!/bin/sh\necho \"check-tools: not on PATH: one two (asked for: $*)\" >&2\nexit 1\n",
    );
    let out = run_script(
        &ci_local,
        fixture.path(),
        stub.path(),
        &["--stages=test"],
        &[],
    );
    assert_eq!(out.status.code(), Some(1), "{}", stderr_of(&out));
    assert!(
        stderr_of(&out).contains("not on PATH: one two (asked for: suite)"),
        "{}",
        stderr_of(&out)
    );
    assert!(
        !stdout_of(&out).contains("STUB_CARGO"),
        "{}",
        stdout_of(&out)
    );
}

#[test]
fn a_suite_kind_with_no_cargo_nextest_is_an_unrun_kind() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let (scripts, ci_local) = ci_local_beside_a_stub_floor_script();
    common::write_executable(
        &scripts.path().join("scripts/nextest-pinned.sh"),
        "#!/bin/sh\necho 'no cargo-nextest here' >&2\nexit 1\n",
    );
    let out = run_script(
        &ci_local,
        fixture.path(),
        stub.path(),
        &["--kinds=fmt,unit"],
        &[],
    );
    assert!(!out.status.success(), "{}", stdout_of(&out));
    let stdout = stdout_of(&out);
    assert_eq!(
        kind_lines(&stdout),
        [
            "passed-kind: fmt",
            "unrun-kind: unit scripts/nextest-pinned.sh provided no cargo-nextest"
        ],
        "{stdout}"
    );
}

#[test]
fn kinds_with_tier_or_stages_is_refused_naming_both_and_runs_nothing() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    for args in [
        ["--kinds=fmt", "--tier=seat"],
        ["--tier=seat", "--kinds=fmt"],
        ["--stages=fmt", "--kinds=fmt"],
        ["--kinds=fmt", "--stages=fmt"],
    ] {
        let out = run_ci_local(fixture.path(), stub.path(), &args, &[]);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        let stderr = stderr_of(&out);
        assert!(
            stderr.contains(&format!(
                "conflicting stage selectors: {} and {} (pass one --tier, one --stages or one --kinds)",
                args[0], args[1]
            )),
            "{args:?}: {stderr}"
        );
        let stdout = stdout_of(&out);
        assert!(!stdout.contains("STUB_CARGO:"), "{args:?}: {stdout}");
        assert_eq!(
            kind_lines(&stdout),
            ["unrun-kind: fmt the run was refused before any kind ran"],
            "{args:?}: {stdout}"
        );
    }
}

#[test]
fn an_unknown_kind_or_an_empty_list_is_refused_before_any_kind_runs() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    let out = run_ci_local(fixture.path(), stub.path(), &["--kinds=fmt,bogus"], &[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr_of(&out).contains(
            "unknown kind: bogus (valid: fmt,clippy,jj-build,model-build,doc,drift,windows,apple,test-kinds,unit,contract,e2e,e2e-content,doctest,stop-kinds,autocrlf,no-test-pause,kill-matrix,scenario-collisions,stop-crossing)"
        ),
        "{}",
        stderr_of(&out)
    );
    let stdout = stdout_of(&out);
    assert!(!stdout.contains("STUB_CARGO:"), "{stdout}");
    assert_eq!(
        kind_lines(&stdout),
        [
            "unrun-kind: fmt the run was refused before any kind ran",
            "unrun-kind: bogus is not a kind of this gate (kinds: fmt,clippy,jj-build,model-build,doc,drift,windows,apple,test-kinds,unit,contract,e2e,e2e-content,doctest,stop-kinds,autocrlf,no-test-pause,kill-matrix,scenario-collisions,stop-crossing)",
        ],
        "{stdout}"
    );

    let out = run_ci_local(fixture.path(), stub.path(), &["--kinds="], &[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr_of(&out).contains("--kinds names no kind"),
        "{}",
        stderr_of(&out)
    );
    assert!(
        !stdout_of(&out).contains("STUB_CARGO:"),
        "{}",
        stdout_of(&out)
    );
}

/// A kind the bound cuts off did not finish, and the kinds after it never
/// began: neither is a red.
#[test]
fn a_kind_cut_off_at_the_bound_and_the_kinds_after_it_are_unrun() {
    let fixture = fixture_repo();
    let stub = stub_bin_dir();
    write_cargo_stub(
        stub.path(),
        "#!/bin/sh\nprintf 'STUB_CARGO: %s\\n' \"$*\"\ncase \"$*\" in *kind-unit*) sleep 600 & wait ;; esac\nexit 0\n",
    );
    let out = run_ci_local(
        fixture.path(),
        stub.path(),
        &["--kinds=fmt,unit,e2e"],
        &[("RWV_GATE_TIMEOUT_SECS", "15")],
    );
    assert_eq!(out.status.code(), Some(124), "{}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert_eq!(
        kind_lines(&stdout),
        [
            "passed-kind: fmt",
            "unrun-kind: unit the run was stopped by a signal or its bound before this kind finished",
            "unrun-kind: e2e never reached: the run was stopped by a signal or its bound",
        ],
        "{stdout}"
    );
}

/// The kinds the script declares, in its `KINDS=(...)` line.
fn kinds_declared() -> Vec<String> {
    let script = std::fs::read_to_string(ci_local_sh()).unwrap();
    script
        .lines()
        .find_map(|line| line.strip_prefix("KINDS=(")?.strip_suffix(')'))
        .expect("ci-local.sh declares KINDS=(...) on one line")
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// The commands a stub-driven run reached, sorted, with the three suite
/// kinds' profile runs folded into the one whole-suite run they partition.
fn commands_reached(stdout: &str) -> Vec<String> {
    let mut commands = Vec::new();
    let mut folded = Vec::new();
    for line in stdout.lines() {
        if !(line.starts_with("STUB_CARGO: ") || line.starts_with("STUB_TEST_KINDS: ")) {
            continue;
        }
        match line.split_once(" --profile kind-") {
            Some((before, rest)) => {
                let (kind, after) = rest.split_once(' ').unwrap_or((rest, ""));
                folded.push((kind.to_owned(), format!("{before} {after}")));
            }
            None => commands.push(line.to_owned()),
        }
    }
    let mut kinds: Vec<&str> = folded.iter().map(|(kind, _)| kind.as_str()).collect();
    kinds.sort_unstable();
    assert_eq!(kinds, ["contract", "e2e", "unit"], "{stdout}");
    assert!(
        folded.windows(2).all(|pair| pair[0].1 == pair[1].1),
        "the suite kinds ran with different arguments: {folded:?}"
    );
    commands.push(folded[0].1.clone());
    commands.sort();
    commands
}

/// The kinds the no-argument gate, the pre-push hook and CI never reach: the
/// release tier runs them, and a kind or stage named alone.
const KINDS_OUTSIDE_THE_GATE: &[&str] = &[
    "e2e-content",
    "kill-matrix",
    "scenario-collisions",
    "stop-crossing",
];

/// The no-argument gate runs exactly what `--kinds` over every kind but the
/// ones outside it runs: a stage the gate runs in no kind, or a kind
/// reaching a command the gate does not run, fails here.
#[test]
fn the_no_argument_gate_runs_exactly_the_union_of_the_kinds() {
    let kinds = kinds_declared();
    assert!(
        KINDS_OUTSIDE_THE_GATE
            .iter()
            .all(|outside| kinds.iter().any(|kind| kind == outside)),
        "{kinds:?}"
    );
    let gate_kinds: Vec<&str> = kinds
        .iter()
        .map(String::as_str)
        .filter(|kind| !KINDS_OUTSIDE_THE_GATE.contains(kind))
        .collect();
    let stub = stub_bin_dir();

    let fixture = fixture_repo();
    let gate = run_ci_local(fixture.path(), stub.path(), &[], &[]);
    assert!(gate.status.success(), "{}", stderr_of(&gate));
    let gate_stdout = stdout_of(&gate);
    assert!(!gate_stdout.contains(KILL_MATRIX_HEADER), "{gate_stdout}");
    assert!(
        !gate_stdout.contains(SCENARIO_COLLISIONS_HEADER),
        "{gate_stdout}"
    );
    assert!(!gate_stdout.contains(E2E_CONTENT_HEADER), "{gate_stdout}");
    assert!(!gate_stdout.contains(STOP_CROSSING_HEADER), "{gate_stdout}");

    let fixture = fixture_repo();
    let union = run_ci_local(
        fixture.path(),
        stub.path(),
        &[&format!("--kinds={}", gate_kinds.join(","))],
        &[],
    );
    assert!(union.status.success(), "{}", stderr_of(&union));
    let union_stdout = stdout_of(&union);

    let mut from_gate: Vec<String> = gate_stdout
        .lines()
        .filter(|line| line.starts_with("STUB_CARGO: ") || line.starts_with("STUB_TEST_KINDS: "))
        .map(str::to_owned)
        .collect();
    from_gate.sort();
    assert_eq!(
        commands_reached(&union_stdout),
        from_gate,
        "--kinds={}:\n{union_stdout}",
        gate_kinds.join(",")
    );
}
