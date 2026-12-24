//! `.githooks/pre-push` used to hand-maintain its own clippy/fmt/test list,
//! which had already drifted from `scripts/ci-local.sh` by the time this was
//! noticed. It now delegates the whole gate to the one script, so there is
//! nothing there left to drift. It also used to run that gate against the
//! working tree the push happened from — a tree that proves nothing about
//! the commit being pushed, and whose surroundings (a weave root's
//! `[workspace]` manifest above the checkout) could red a green commit. It
//! now checks out the tip of each pushed ref into a throwaway detached worktree
//! under the temp dir and gates that.
//!
//! The first test pins the delegation at the source-text level: no bare
//! `cargo` invocation survives in the hook outside its own comments. The
//! rest drive the hook as a real subprocess — against an isolated fixture
//! carrying its own copy of `scripts/ci-local.sh`, never the live checkout —
//! with stub `cargo`/`rustup`/`gh` on `PATH`, feeding the
//! `<local_ref> <local_sha> <remote_ref> <remote_sha>` lines git writes to
//! the hook's stdin. They pin that the gate keys on the pushed commits
//! (once per distinct commit; deletions and empty pushes gate nothing) and
//! that both the gate and the version-tag check read the pushed commit's
//! tree, in both directions: a broken working tree cannot red a green
//! commit, and a green working tree cannot green a broken commit.
//!
//! `#![cfg(unix)]`: `.githooks/pre-push` is a `#!/bin/sh` script; every
//! helper here exists for a target this suite already can't run on, and a
//! per-test `#[cfg(unix)]` would strand them as dead code on the platform
//! that denies warnings on the host target.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::common;

const ZERO_SHA: &str = "0000000000000000000000000000000000000000";

// Not `exit 1`: that exact body is the needle hook_fixture_portability_test
// keys its refusing-git-hook corpus on, and these fixtures are failing gate
// scripts, not git hooks — a different class that must not enter that scan.
const BROKEN_GATE: &str = "#!/bin/sh\nexit 7\n";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn pre_push_hook() -> PathBuf {
    repo_root().join(".githooks/pre-push")
}

fn non_comment_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter(|l| !l.trim_start().starts_with('#'))
}

/// True when `line` names the command `cargo` — the word, not a prefix of
/// `cargo_version` and not the `Cargo.toml` the hook legitimately reads.
fn names_the_cargo_command(line: &str) -> bool {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    line.match_indices("cargo").any(|(at, _)| {
        !word(line[..at].chars().next_back()) && !word(line[at + "cargo".len()..].chars().next())
    })
}

/// Structural license: a prohibition over an enumerable population — the
/// hook's own non-comment lines. The behavioral sibling below, which holds
/// the hook's cargo invocations to one direct gate run's per gated commit,
/// sees only invocations on a path the fixture drives whose output reaches the
/// hook's stdout, and both of those
/// are escapable: a `cargo` call in the CI-not-green refusal arm, which the
/// `gh` stub makes unreachable, and a `cargo` call whose output is redirected
/// both leave that count unchanged. Neither is escapable here, because this
/// reads the file rather than a run of it.
///
/// Scope, and therefore the coverage boundary: `.githooks/pre-push` only,
/// lines not starting with `#`, matching `cargo` as a word. Invisible to it —
/// a cargo run reached through a variable or a shell function (`$CARGO
/// clippy`, `c() { cargo "$@"; }`), a gate script the hook delegates to that
/// itself drifts, and every other file in the repo.
///
/// The complement runs the other way: the hook can delegate to
/// `scripts/ci-local.sh --stages=check` — no bare cargo, still a subset gate —
/// and only the behavioral count reddens.
#[test]
fn contains_no_bare_cargo_invocations() {
    let text = std::fs::read_to_string(pre_push_hook()).expect("pre-push hook should exist");
    for line in non_comment_lines(&text) {
        assert!(
            !names_the_cargo_command(line),
            "pre-push hook invokes cargo directly, bypassing scripts/ci-local.sh: {line:?}"
        );
    }
    assert!(
        non_comment_lines(&text).any(|l| l.contains("scripts/ci-local.sh")),
        "pre-push hook should delegate to scripts/ci-local.sh"
    );
}

/// The predicate above is the instrument, so it gets fed a known red and a
/// known green: the hook's own `cargo_version=` assignment and the
/// `Cargo.toml` blob it reads are what a naive substring match trips on.
#[test]
fn the_cargo_command_predicate_separates_invocations_from_mentions() {
    for invocation in [
        "cargo build --release",
        "  cargo fmt --all -- --check >/dev/null 2>&1",
        "CARGO_INCREMENTAL=0 cargo test",
        "(cd \"$dir\" && cargo xtask)",
    ] {
        assert!(
            names_the_cargo_command(invocation),
            "should read as a cargo invocation: {invocation:?}"
        );
    }
    for mention in [
        "      cargo_version=\"v$(git cat-file blob \"$local_sha:Cargo.toml\")\"",
        "if [ \"$tag\" != \"$cargo_version\" ]; then",
        "CARGO_INCREMENTAL=0 RUSTC_WRAPPER=\"$rustc_wrapper\" ./scripts/ci-local.sh",
    ] {
        assert!(
            !names_the_cargo_command(mention),
            "should not read as a cargo invocation: {mention:?}"
        );
    }
}

const STUB_CARGO: &str = "#!/bin/sh\n\
if [ \"$1\" = metadata ]; then printf '{\"target_directory\":\"%s/target\"}\\n' \"$PWD\"; exit 0; fi\n\
printf 'STUB_CARGO: %s\\n' \"$*\"\nexit 0\n";

// Always reports the target installed, so the delegated gate's windows stage
// runs the check (via the stub cargo above) rather than skipping — these tests
// count one cargo invocation per stage and a skip would silently drop one.
const STUB_RUSTUP: &str = "#!/bin/sh\n\
if [ \"$*\" = \"target list --installed\" ]; then\n\
    echo x86_64-pc-windows-msvc\n\
    exit 0\n\
fi\n\
exit 0\n";

// Answers the two queries the version-tag stanza makes: a repo slug for
// `gh repo view` and a green conclusion for `gh api`. The fixture has no
// remote, so the real gh would fail before either answer.
const STUB_GH: &str = "#!/bin/sh\n\
case \"$1\" in\n\
    repo) echo stub/stub ;;\n\
    api) echo success ;;\n\
esac\n\
exit 0\n";

fn head_sha(root: &Path) -> String {
    common::git_in(root, &["rev-parse", "HEAD"])
}

fn write_executable(path: &Path, body: &str) {
    common::write_executable(path, body);
}

/// A fixture carrying every tracked file under `scripts/` and every tracked
/// table `tests/*.tsv` (copied from this checkout, so a file the gate comes to
/// read is there), with stubs for the two scripts that would build or list, a `Cargo.toml` at version 0.0.1 for the version-tag stanza, and
/// the three artifact directories the drift stage diffs, so driving the real
/// hook never touches this checkout's working tree.
fn fixture_repo() -> tempfile::TempDir {
    let dir = common::tempdir().expect("tempdir");
    let root = dir.path();

    let listed = crate::common::cleared_env::command("git")
        .args(["ls-files", "--", "scripts", "tests/*.tsv"])
        .current_dir(repo_root())
        .output()
        .unwrap();
    assert!(listed.status.success(), "{listed:?}");
    for rel in String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter(|rel| !matches!(*rel, "scripts/nextest-pinned.sh" | "scripts/test-kinds.sh"))
    {
        let to = root.join(rel);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        common::copy_executable(&repo_root().join(rel), &to);
    }
    write_executable(
        &root.join("scripts/nextest-pinned.sh"),
        "#!/bin/sh\nexit 0\n",
    );
    write_executable(&root.join("scripts/test-kinds.sh"), "#!/bin/sh\nexit 0\n");

    std::fs::copy(
        repo_root().join(".gitattributes"),
        root.join(".gitattributes"),
    )
    .unwrap();

    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.0.1\"\n",
    )
    .unwrap();

    for sub in [
        "docs/reference/explain",
        "docs/reference/schemas",
        "docs/reference/prime",
    ] {
        std::fs::create_dir_all(root.join(sub)).unwrap();
        std::fs::write(root.join(sub).join("placeholder.txt"), "generated\n").unwrap();
    }

    common::git_in(root, &["init", "-q", "--initial-branch=main"]);
    common::git_in(root, &["config", "user.email", "test@test.com"]);
    common::git_in(root, &["config", "user.name", "Test"]);
    common::git_in(root, &["add", "-A"]);
    common::git_in(root, &["commit", "-q", "-m", "init"]);
    dir
}

/// Run the real hook in `cwd` with the given stdin lines and the stub
/// toolchain first on PATH.
/// A `PATH` with the stub toolchain first, and the directory holding it.
fn stub_path() -> (tempfile::TempDir, String) {
    let stub_dir = common::tempdir().expect("tempdir");
    for (name, body) in [
        ("cargo", STUB_CARGO),
        ("rustup", STUB_RUSTUP),
        ("gh", STUB_GH),
    ] {
        write_executable(&stub_dir.path().join(name), body);
    }
    let real_path = std::env::var("PATH").unwrap_or_default();
    let path = format!("{}:{real_path}", stub_dir.path().display());
    (stub_dir, path)
}

fn run_hook(cwd: &Path, stdin: &str) -> std::process::Output {
    let (_stubs, path) = stub_path();
    let mut hook = crate::common::cleared_env::command(pre_push_hook());
    let mut child = hook
        .current_dir(cwd)
        .env("PATH", &path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("pre-push hook should run");
    use std::io::Write;
    child
        .stdin
        .take()
        .expect("stdin piped")
        .write_all(stdin.as_bytes())
        .expect("write hook stdin");
    child.wait_with_output().expect("hook should exit")
}

/// The `cargo` invocations one run of `scripts/ci-local.sh` makes, read by
/// running it directly in a fresh fixture with the stub toolchain.
fn cargo_runs_of_one_gate() -> &'static [String] {
    static RUNS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    RUNS.get_or_init(|| {
        let fixture = fixture_repo();
        let (_stubs, path) = stub_path();
        let mut gate =
            crate::common::cleared_env::command(fixture.path().join("scripts/ci-local.sh"));
        let out = gate
            .current_dir(fixture.path())
            .env("PATH", &path)
            .output()
            .expect("the gate script runs");
        assert!(
            out.status.success(),
            "the gate script, run directly, failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let runs = stub_cargo_lines(&out);
        assert!(
            runs.iter()
                .any(|r| r == "nextest run --config-file .config/nextest.toml --release --no-fail-fast --features test-pause"),
            "one gate run did not reach the test stage: {runs:?}"
        );
        runs
    })
}

fn stub_cargo_lines(out: &std::process::Output) -> Vec<String> {
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.strip_prefix("STUB_CARGO: "))
        .map(str::to_owned)
        .collect()
}

fn stub_cargo_count(out: &std::process::Output) -> usize {
    String::from_utf8_lossy(&out.stdout)
        .matches("STUB_CARGO:")
        .count()
}

fn assert_green(out: &std::process::Output, expected_gate_runs: usize) {
    assert!(
        out.status.success(),
        "hook should pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        stub_cargo_lines(out),
        std::iter::repeat_n(cargo_runs_of_one_gate(), expected_gate_runs)
            .flatten()
            .cloned()
            .collect::<Vec<_>>(),
        "expected one whole gate's cargo invocations per gated commit:\n{stdout}"
    );
    assert!(stdout.contains("pre-push: all checks passed"));
}

#[test]
fn a_branch_push_gates_the_pushed_commit_once() {
    let fixture = fixture_repo();
    let head = head_sha(fixture.path());

    let out = run_hook(
        fixture.path(),
        &format!("refs/heads/main {head} refs/heads/main {ZERO_SHA}\n"),
    );

    assert_green(&out, 1);
    assert!(String::from_utf8_lossy(&out.stdout).contains("All checks passed."));
}

#[test]
fn an_empty_push_gates_nothing() {
    let fixture = fixture_repo();
    let out = run_hook(fixture.path(), "");
    assert_green(&out, 0);
}

#[test]
fn a_deletion_push_gates_nothing() {
    let fixture = fixture_repo();
    let head = head_sha(fixture.path());

    let out = run_hook(
        fixture.path(),
        &format!("refs/heads/gone {ZERO_SHA} refs/heads/gone {head}\n"),
    );

    assert_green(&out, 0);
}

#[test]
fn two_refs_at_one_commit_gate_it_once() {
    let fixture = fixture_repo();
    let head = head_sha(fixture.path());

    let out = run_hook(
        fixture.path(),
        &format!(
            "refs/heads/main {head} refs/heads/main {ZERO_SHA}\n\
             refs/heads/other {head} refs/heads/other {ZERO_SHA}\n"
        ),
    );

    assert_green(&out, 1);
}

#[test]
fn a_broken_working_tree_cannot_red_a_green_commit() {
    let fixture = fixture_repo();
    let head = head_sha(fixture.path());

    // Uncommitted breakage: the old hook ran this and failed; the new hook
    // gates the committed copy in a worktree and never reads it.
    write_executable(&fixture.path().join("scripts/ci-local.sh"), BROKEN_GATE);

    let out = run_hook(
        fixture.path(),
        &format!("refs/heads/main {head} refs/heads/main {ZERO_SHA}\n"),
    );

    assert_green(&out, 1);
}

#[test]
fn a_green_working_tree_cannot_green_a_red_commit() {
    let fixture = fixture_repo();
    let good = std::fs::read_to_string(fixture.path().join("scripts/ci-local.sh")).unwrap();

    write_executable(&fixture.path().join("scripts/ci-local.sh"), BROKEN_GATE);
    common::git_in(fixture.path(), &["commit", "-q", "-am", "break the gate"]);
    let red = head_sha(fixture.path());

    // Working tree restored to green, red commit pushed: the hook must
    // believe the commit.
    write_executable(&fixture.path().join("scripts/ci-local.sh"), &good);

    let out = run_hook(
        fixture.path(),
        &format!("refs/heads/main {red} refs/heads/main {ZERO_SHA}\n"),
    );

    assert!(
        !out.status.success(),
        "hook must fail on a commit whose gate script fails:\nstdout:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains("pre-push: all checks passed"));
}

#[test]
fn a_mismatched_version_tag_is_refused_before_the_gate_runs() {
    let fixture = fixture_repo();
    let head = head_sha(fixture.path());

    let out = run_hook(
        fixture.path(),
        &format!("refs/tags/v9.9.9 {head} refs/tags/v9.9.9 {ZERO_SHA}\n"),
    );

    assert!(
        !out.status.success(),
        "hook must refuse a tag that does not match the tagged Cargo.toml:\nstdout:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("does not match Cargo.toml version v0.0.1"));
    assert_eq!(
        stub_cargo_count(&out),
        0,
        "the cheap tag refusal must come before any build:\n{stdout}"
    );
}

#[test]
fn the_tag_version_check_reads_the_pushed_commit_not_the_working_tree() {
    let fixture = fixture_repo();
    let head = head_sha(fixture.path());

    // Uncommitted version bump: the committed manifest still says 0.0.1, and
    // that is the version the tag must match.
    std::fs::write(
        fixture.path().join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"9.9.9\"\n",
    )
    .unwrap();

    let out = run_hook(
        fixture.path(),
        &format!("refs/tags/v0.0.1 {head} refs/tags/v0.0.1 {ZERO_SHA}\n"),
    );

    assert_green(&out, 1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("tag v0.0.1 matches Cargo.toml"));
    assert!(stdout.contains("CI is green on"));
}

const FLOOR: &str = "0.27.0";

fn good_line(version: &str, open_regression: u32) -> String {
    format!(
        "{{\"version\":\"{version}\",\"range\":{{\"from_tag\":\"v0.26.0\",\"to_version\":\"{version}\"}},\
         \"date\":\"2026-12-01\",\"items\":12,\
         \"findings\":{{\"coverage\":1,\"repair_test\":0,\"claim\":2,\"register\":0,\"allowlist\":0}},\
         \"open_regression\":{open_regression},\"filed\":3}}\n"
    )
}

/// The fixture committed at `version`, with `record` (when given) as
/// `release-reviews.jsonl` in that same commit; returns the tag push line.
fn release_push(fixture: &Path, version: &str, record: Option<&str>) -> String {
    std::fs::write(
        fixture.join("Cargo.toml"),
        format!("[package]\nname = \"fixture\"\nversion = \"{version}\"\n"),
    )
    .unwrap();
    if let Some(record) = record {
        std::fs::write(fixture.join("release-reviews.jsonl"), record).unwrap();
    }
    common::git_in(fixture, &["add", "-A"]);
    common::git_in(fixture, &["commit", "-q", "-m", "release"]);
    let head = head_sha(fixture);
    format!("refs/tags/v{version} {head} refs/tags/v{version} {ZERO_SHA}\n")
}

fn assert_refused_for_review(out: &std::process::Output, needle: &str) {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "hook must refuse:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stderr.contains(needle),
        "refusal should say {needle:?}:\n{stderr}"
    );
    assert!(stdout.contains("no passing release-review record"));
    assert!(
        !stdout.contains("CI is green"),
        "refusal must precede the CI query:\n{stdout}"
    );
    assert_eq!(stub_cargo_count(out), 0);
}

#[test]
fn a_tag_at_the_floor_with_a_good_record_passes() {
    let fixture = fixture_repo();
    let push = release_push(fixture.path(), FLOOR, Some(&good_line(FLOOR, 0)));

    let out = run_hook(fixture.path(), &push);

    assert_green(&out, 1);
    assert!(String::from_utf8_lossy(&out.stdout).contains("release-review record is in order"));
}

#[test]
fn a_tag_at_the_floor_with_no_record_file_is_refused() {
    let fixture = fixture_repo();
    let push = release_push(fixture.path(), FLOOR, None);

    let out = run_hook(fixture.path(), &push);

    assert_refused_for_review(&out, "has no line for 0.27.0");
}

#[test]
fn a_tag_with_a_record_only_for_another_version_is_refused() {
    let fixture = fixture_repo();
    let push = release_push(fixture.path(), "0.27.1", Some(&good_line("0.27.0", 0)));

    let out = run_hook(fixture.path(), &push);

    assert_refused_for_review(&out, "has no line for 0.27.1");
}

#[test]
fn a_tag_with_open_regression_findings_is_refused() {
    let fixture = fixture_repo();
    let push = release_push(fixture.path(), FLOOR, Some(&good_line(FLOOR, 2)));

    let out = run_hook(fixture.path(), &push);

    assert_refused_for_review(&out, "2 open regression-class finding(s)");
}

#[test]
fn a_malformed_record_line_is_refused() {
    let fixture = fixture_repo();
    let push = release_push(fixture.path(), FLOOR, Some("{\"version\":\"0.27.0\"}\n"));

    let out = run_hook(fixture.path(), &push);

    assert_refused_for_review(&out, "line 1: keys are");
}

#[test]
fn two_lines_for_one_version_are_refused() {
    let fixture = fixture_repo();
    let twice = format!("{}{}", good_line(FLOOR, 0), good_line(FLOOR, 0));
    let push = release_push(fixture.path(), FLOOR, Some(&twice));

    let out = run_hook(fixture.path(), &push);

    assert_refused_for_review(&out, "2 lines for 0.27.0");
}

#[test]
fn a_tag_below_the_floor_needs_no_record() {
    let fixture = fixture_repo();
    let push = release_push(fixture.path(), "0.26.9", None);

    let out = run_hook(fixture.path(), &push);

    assert_green(&out, 1);
}

#[test]
fn the_record_is_read_from_the_pushed_commit_not_the_working_tree() {
    let fixture = fixture_repo();
    let push = release_push(fixture.path(), FLOOR, None);
    std::fs::write(
        fixture.path().join("release-reviews.jsonl"),
        good_line(FLOOR, 0),
    )
    .unwrap();

    let out = run_hook(fixture.path(), &push);

    assert_refused_for_review(&out, "has no line for 0.27.0");
}

#[test]
fn a_line_made_by_the_record_verb_passes_the_check() {
    let fixture = fixture_repo();
    let script = repo_root().join("scripts/release-review.py");
    let file = fixture.path().join("release-reviews.jsonl");
    let out = crate::common::cleared_env::command("python3")
        .args(["-I"])
        .arg(&script)
        .args(["record", "--version", FLOOR, "--from-tag", "v0.26.0"])
        .args(["--items", "5", "--coverage", "1", "--repair-test", "0"])
        .args(["--claim", "0", "--register", "0", "--allowlist", "0"])
        .args([
            "--open-regression",
            "0",
            "--filed",
            "1",
            "--date",
            "2026-12-01",
        ])
        .arg("--file")
        .arg(&file)
        .output()
        .expect("record verb runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let record = std::fs::read_to_string(&file).unwrap();
    let push = release_push(fixture.path(), FLOOR, Some(&record));

    assert_green(&run_hook(fixture.path(), &push), 1);
}

#[test]
fn the_release_workflow_enforces_the_same_floor_as_the_hook() {
    let floor_arg = format!("check --floor {FLOOR}");
    let hook = std::fs::read_to_string(pre_push_hook()).unwrap();
    let gate = std::fs::read_to_string(repo_root().join(".github/workflows/require-green-ci.yml"))
        .unwrap();
    let release =
        std::fs::read_to_string(repo_root().join(".github/workflows/release.yml")).unwrap();
    assert!(hook.contains(&floor_arg), "hook lost the floor rule");
    assert!(
        gate.contains(&floor_arg),
        "require-green-ci.yml lost the floor rule"
    );
    assert!(
        release.contains("uses: ./.github/workflows/require-green-ci.yml"),
        "release.yml no longer calls the gate its artifacts wait on"
    );
}

/// dist refuses to plan a release whose release.yml differs from what it
/// generates, so a job added there by hand stops every release before it
/// starts. Custom jobs are declared in dist-workspace.toml instead.
#[test]
fn release_yml_holds_only_the_custom_jobs_dist_is_told_of() {
    let release =
        std::fs::read_to_string(repo_root().join(".github/workflows/release.yml")).unwrap();
    let config = std::fs::read_to_string(repo_root().join("dist-workspace.toml")).unwrap();
    for line in release.lines() {
        let Some(job) = line.strip_prefix("  custom-") else {
            continue;
        };
        let job = job.trim_end_matches(':');
        assert!(
            config.contains(&format!("\"./{job}\"")),
            "release.yml has a custom job {job} that dist-workspace.toml does not declare"
        );
    }
}

fn items_repo() -> tempfile::TempDir {
    let dir = common::tempdir().expect("tempdir");
    let root = dir.path();
    common::git_in(root, &["init", "-q", "-b", "main"]);
    common::git_in(root, &["config", "user.email", "t@example.com"]);
    common::git_in(root, &["config", "user.name", "T"]);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::write(root.join("src/cli.rs"), "// cli\n").unwrap();
    std::fs::write(root.join("docs/page.md"), "page\n").unwrap();
    common::git_in(root, &["add", "."]);
    common::git_in(root, &["commit", "-q", "-m", "first"]);
    common::git_in(root, &["tag", "v0.1.0"]);
    std::fs::write(root.join("src/cli.rs"), "// cli\n// a new flag\n").unwrap();
    std::fs::write(root.join("docs/page.md"), "page\nreworded\n").unwrap();
    common::git_in(root, &["commit", "-q", "-am", "second"]);
    dir
}

fn run_items(repo: &Path, from_tag: &str) -> std::process::Output {
    crate::common::cleared_env::command("python3")
        .arg("-I")
        .arg(repo_root().join("scripts/release-review.py"))
        .args(["items", from_tag])
        .current_dir(repo)
        .output()
        .expect("items verb runs")
}

#[test]
fn the_items_verb_lists_the_commits_and_each_surface_diff_since_the_tag() {
    let repo = items_repo();

    let out = run_items(repo.path(), "v0.1.0");

    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let at = |needle: &str| {
        text.find(needle)
            .unwrap_or_else(|| panic!("no `{needle}` in:\n{text}"))
    };
    let commits = at("# commits since v0.1.0");
    let clap = at("# clap surface");
    let checks = at("# check violations");
    let strings = at("# user-facing strings");
    let docs = at("# docs");
    let allowlist = at("# coverage allowlist");
    assert!(
        commits < clap && clap < checks && checks < strings && strings < docs && docs < allowlist
    );
    assert!(text[commits..clap].contains("second"), "{text}");
    assert!(!text[commits..clap].contains("first"), "{text}");
    assert!(text[clap..checks].contains("+// a new flag"), "{text}");
    assert!(text[strings..docs].contains("+// a new flag"), "{text}");
    assert!(text[docs..allowlist].contains("+reworded"), "{text}");
}

#[test]
fn the_items_verb_fails_for_a_tag_the_repository_lacks() {
    let repo = items_repo();

    let out = run_items(repo.path(), "v9.9.9");

    assert!(!out.status.success());
}
