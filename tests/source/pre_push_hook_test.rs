//! `.githooks/pre-push` used to hand-maintain its own clippy/fmt/test list,
//! which had already drifted from `scripts/ci-local.sh` by the time this was
//! noticed. It now delegates to the one script, naming the quick kinds it
//! runs and the kinds it leaves to GitHub's CI, so there is nothing there
//! left to drift. It also used to run that gate against the working tree the
//! push happened from — a tree that proves nothing about the commit being
//! pushed, and whose surroundings (a weave root's `[workspace]` manifest
//! above the checkout) could red a green commit. It now checks out the tip of
//! each pushed ref into a detached worktree outside the clone and gates that:
//! one kept worktree per clone under the cache directory, whose build output
//! survives between pushes, or a throwaway one under the temp dir when
//! another push holds the kept one.
//!
//! The first test pins the delegation at the source-text level: no bare
//! `cargo` invocation survives in the hook outside its own comments. The
//! rest drive the hook as a real subprocess — against an isolated fixture
//! carrying its own copy of `scripts/ci-local.sh`, never the live checkout,
//! with a cache directory of the test's own —
//! with stub `cargo`/`rustup`/`gh` on `PATH`, feeding the
//! `<local_ref> <local_sha> <remote_ref> <remote_sha>` lines git writes to
//! the hook's stdin. They pin that the gate keys on the pushed commits
//! (once per distinct commit; deletions and empty pushes gate nothing), that
//! both the gate and the version-tag check read the pushed commit's tree, in
//! both directions: a broken working tree cannot red a green commit, and a
//! green working tree cannot green a broken commit; and that the kept
//! worktree carries its build output and nothing else from one push to the
//! next, and never stops a push, busy or left behind by a killed one.
//!
//! `#![cfg(unix)]`: `.githooks/pre-push` is a `#!/bin/sh` script; every
//! helper here exists for a target this suite already can't run on, and a
//! per-test `#[cfg(unix)]` would strand them as dead code on the platform
//! that denies warnings on the host target.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Stdio;

use repoweave::path_spelling::CanonicalPath;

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
/// `scripts/ci-local.sh` with fewer kinds than it names — no bare cargo,
/// still a smaller gate — and only the behavioral count reddens.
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

    std::fs::write(root.join(".gitignore"), "/target\n").unwrap();
    std::fs::write(
        root.join("rust-toolchain.toml"),
        "[toolchain]\nchannel = \"1.0.0\"\n",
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

/// A `PATH` with the stub toolchain first, `cargo` as `cargo_body`, and the
/// directory holding it.
fn stub_path_with(cargo_body: &str) -> (tempfile::TempDir, String) {
    let stub_dir = common::tempdir().expect("tempdir");
    for (name, body) in [
        ("cargo", cargo_body),
        ("rustup", STUB_RUSTUP),
        ("gh", STUB_GH),
    ] {
        write_executable(&stub_dir.path().join(name), body);
    }
    let real_path = std::env::var("PATH").unwrap_or_default();
    let path = format!("{}:{real_path}", stub_dir.path().display());
    (stub_dir, path)
}

fn stub_path() -> (tempfile::TempDir, String) {
    stub_path_with(STUB_CARGO)
}

/// One way of running the real hook: the cache directory it keeps its
/// worktree under, the `cargo` it finds, and any variable it is handed.
struct Push<'a> {
    cache: &'a Path,
    cargo: &'a str,
    env: Vec<(&'a str, std::ffi::OsString)>,
    env_removed: Vec<&'a str>,
}

impl<'a> Push<'a> {
    fn cached_in(cache: &'a Path) -> Self {
        Push {
            cache,
            cargo: STUB_CARGO,
            env: Vec::new(),
            env_removed: Vec::new(),
        }
    }

    fn run(&self, cwd: &Path, stdin: &str) -> std::process::Output {
        let (_stubs, path) = stub_path_with(self.cargo);
        let mut hook = crate::common::cleared_env::command(pre_push_hook());
        hook.current_dir(cwd)
            .env("PATH", &path)
            .env("XDG_CACHE_HOME", self.cache);
        for (name, value) in &self.env {
            hook.env(name, value);
        }
        for name in &self.env_removed {
            hook.env_remove(name);
        }
        let mut child = hook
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
}

/// Run the real hook in `cwd` with the given stdin lines, the stub toolchain
/// first on PATH, and a cache directory no other run shares.
fn run_hook(cwd: &Path, stdin: &str) -> std::process::Output {
    let cache = common::tempdir().expect("tempdir");
    Push::cached_in(cache.path()).run(cwd, stdin)
}

/// The value of the hook's `<name>=a,b,c` line, split at the commas.
fn hook_list(name: &str) -> Vec<String> {
    let hook = std::fs::read_to_string(pre_push_hook()).unwrap();
    let prefix = format!("{name}=");
    hook.lines()
        .find_map(|line| line.strip_prefix(prefix.as_str()))
        .unwrap_or_else(|| panic!("the hook has no {prefix} line"))
        .split(',')
        .map(str::to_owned)
        .collect()
}

/// The kinds the hook runs on each pushed commit.
fn hook_kinds() -> Vec<String> {
    hook_list("hook_kinds")
}

/// The `cargo` invocations one run of `scripts/ci-local.sh` over the hook's
/// kinds makes, read by running it directly in a fresh fixture with the stub
/// toolchain.
fn cargo_runs_of_the_hook_kinds() -> &'static [String] {
    static RUNS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    RUNS.get_or_init(|| {
        let fixture = fixture_repo();
        let (_stubs, path) = stub_path();
        let mut gate =
            crate::common::cleared_env::command(fixture.path().join("scripts/ci-local.sh"));
        let out = gate
            .current_dir(fixture.path())
            .arg(format!("--kinds={}", hook_kinds().join(",")))
            .env("PATH", &path)
            .output()
            .expect("the gate script runs");
        assert!(
            out.status.success(),
            "the gate script, run directly over the hook's kinds, failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let runs = stub_cargo_lines(&out);
        assert!(
            runs.iter()
                .any(|r| r == "nextest run --config-file .config/nextest.toml --profile kind-unit --release --no-fail-fast --features test-pause"),
            "the hook's kinds did not reach the unit kind: {runs:?}"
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
        std::iter::repeat_n(cargo_runs_of_the_hook_kinds(), expected_gate_runs)
            .flatten()
            .cloned()
            .collect::<Vec<_>>(),
        "expected the hook kinds' cargo invocations once per gated commit:\n{stdout}"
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
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(&format!(
            "All checks passed (kinds: {}).",
            hook_kinds().join(",")
        )),
        "{stdout}"
    );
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

/// The kinds the no-argument gate, the hook and CI never reach: the release
/// tier runs them, and a kind or stage named alone.
const KINDS_OUTSIDE_THE_GATE: &[&str] = &[
    "e2e-content",
    "kill-matrix",
    "scenario-collisions",
    "stop-crossing",
];

/// The kinds `scripts/ci-local.sh` declares, in its `KINDS=(...)` line.
fn kinds_declared() -> Vec<String> {
    let script = std::fs::read_to_string(repo_root().join("scripts/ci-local.sh")).unwrap();
    script
        .lines()
        .find_map(|line| line.strip_prefix("KINDS=(")?.strip_suffix(')'))
        .expect("ci-local.sh declares KINDS=(...) on one line")
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// What the hook runs and what it says GitHub's CI runs are, between them,
/// every kind of the full gate, each named once.
#[test]
fn the_hook_kinds_and_the_kinds_left_to_ci_are_the_full_gate_between_them() {
    let mut named: Vec<String> = hook_kinds()
        .into_iter()
        .chain(hook_list("ci_only_kinds"))
        .collect();
    named.sort();
    let mut gate: Vec<String> = kinds_declared()
        .into_iter()
        .filter(|kind| !KINDS_OUTSIDE_THE_GATE.contains(&kind.as_str()))
        .collect();
    gate.sort();
    assert_eq!(named, gate);
}

#[test]
fn the_closing_line_names_the_kinds_that_ran_and_leaves_the_rest_to_ci() {
    let fixture = fixture_repo();
    let head = head_sha(fixture.path());

    let out = run_hook(fixture.path(), &branch_push(&head));

    assert_green(&out, 1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        stdout.lines().last(),
        Some(
            format!(
                "pre-push: all checks passed: {} ran on each pushed commit; \
                 GitHub's CI runs the rest of the full gate: {}",
                hook_kinds().join(","),
                hook_list("ci_only_kinds").join(",")
            )
            .as_str()
        ),
        "{stdout}"
    );
}

fn branch_push(commit: &str) -> String {
    format!("refs/heads/main {commit} refs/heads/main {ZERO_SHA}\n")
}

/// The folder the hook says it gated in, from its `pre-push: in <dir><tail>`
/// line.
fn gate_folder(out: &std::process::Output, tail: &str) -> Option<PathBuf> {
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|line| {
            let rest = line.strip_prefix("pre-push: in ")?;
            let at = rest.find(tail)?;
            Some(PathBuf::from(&rest[..at]))
        })
}

const KEPT_TAIL: &str = ", the worktree this clone keeps,";
const THROWAWAY_TAIL: &str = ", a throwaway worktree,";

fn kept_folder(out: &std::process::Output) -> PathBuf {
    gate_folder(out, KEPT_TAIL).unwrap_or_else(|| {
        panic!(
            "the hook did not gate in its kept folder:\n{}",
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

fn under(path: &Path, dir: &Path) -> bool {
    CanonicalPath::of(dir).contains(&CanonicalPath::of(path))
}

fn kept_root(cache: &Path) -> PathBuf {
    cache.join("rwv/pre-push")
}

/// A commit on top of HEAD with one line added to `Cargo.toml`.
fn commit_one_line(fixture: &Path, line: &str) -> String {
    let manifest = fixture.join("Cargo.toml");
    let mut text = std::fs::read_to_string(&manifest).unwrap();
    text.push_str(&format!("# {line}\n"));
    std::fs::write(&manifest, text).unwrap();
    common::git_in(fixture, &["commit", "-q", "-am", line]);
    head_sha(fixture)
}

fn mark_built(kept: &Path) -> PathBuf {
    let marker = kept.join("target/built-by-an-earlier-push");
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(&marker, "").unwrap();
    marker
}

#[test]
fn a_second_push_builds_in_the_folder_the_first_left() {
    let fixture = fixture_repo();
    let cache = common::tempdir().expect("tempdir");
    let push = Push::cached_in(cache.path());

    let out = push.run(fixture.path(), &branch_push(&head_sha(fixture.path())));
    assert_green(&out, 1);
    let kept = kept_folder(&out);
    assert!(under(&kept, &kept_root(cache.path())), "{kept:?}");
    let marker = mark_built(&kept);

    let second = commit_one_line(fixture.path(), "a one-line change");
    let out = push.run(fixture.path(), &branch_push(&second));

    assert_green(&out, 1);
    assert_eq!(kept_folder(&out), kept);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("building on its target/."), "{stdout}");
    assert!(marker.exists(), "the build output did not survive the push");
    assert_eq!(head_sha(&kept), second);
}

/// A `cargo` that fails the gate when `path` stands in the folder it runs in,
/// and otherwise answers as the stub toolchain's does.
fn cargo_refusing(path: &str) -> String {
    format!(
        "#!/bin/sh\n[ ! -e {path} ] || {{ echo 'STUB_CARGO: saw {path}'; exit 9; }}\n{}",
        STUB_CARGO.strip_prefix("#!/bin/sh\n").unwrap()
    )
}

#[test]
fn what_an_earlier_push_left_in_the_kept_folder_does_not_reach_the_gate() {
    let fixture = fixture_repo();
    let cache = common::tempdir().expect("tempdir");
    let stray = "stray/untracked";
    let cargo = cargo_refusing(stray);
    let push = Push {
        cargo: &cargo,
        ..Push::cached_in(cache.path())
    };
    let head = head_sha(fixture.path());

    let out = push.run(fixture.path(), &branch_push(&head));
    assert_green(&out, 1);
    let kept = kept_folder(&out);
    let marker = mark_built(&kept);
    std::fs::create_dir_all(kept.join("stray")).unwrap();
    std::fs::write(kept.join(stray), "").unwrap();
    std::fs::write(
        kept.join("scripts/nextest-pinned.sh"),
        "#!/bin/sh\nexit 3\n",
    )
    .unwrap();

    let out = push.run(fixture.path(), &branch_push(&head));

    assert_green(&out, 1);
    assert_eq!(kept_folder(&out), kept);
    assert!(!kept.join(stray).exists());
    assert!(marker.exists(), "the clean took the build output too");
}

#[test]
fn a_red_commit_after_a_green_one_is_red_in_the_kept_folder() {
    let fixture = fixture_repo();
    let cache = common::tempdir().expect("tempdir");
    let push = Push::cached_in(cache.path());

    let out = push.run(fixture.path(), &branch_push(&head_sha(fixture.path())));
    assert_green(&out, 1);
    let kept = kept_folder(&out);

    write_executable(&fixture.path().join("scripts/ci-local.sh"), BROKEN_GATE);
    common::git_in(fixture.path(), &["commit", "-q", "-am", "break the gate"]);
    let out = push.run(fixture.path(), &branch_push(&head_sha(fixture.path())));

    assert_eq!(kept_folder(&out), kept);
    assert!(
        !out.status.success(),
        "hook must fail on a commit whose gate script fails:\nstdout:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// The kernel lock on `path`, held by another process until this is dropped.
struct HeldLock(std::process::Child);

impl HeldLock {
    fn on(path: &Path) -> Self {
        let mut child = crate::common::cleared_env::command("perl")
            .args([
                "-MFcntl=:flock",
                "-e",
                "open(my $f, '>>', $ARGV[0]) or die \"open: $!\"; \
                 flock($f, LOCK_EX) or die \"flock: $!\"; \
                 $| = 1; print \"held\\n\"; <STDIN>;",
            ])
            .arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("perl runs");
        let mut line = String::new();
        use std::io::BufRead;
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line, "held\n", "the lock on {path:?} was not taken");
        HeldLock(child)
    }
}

impl Drop for HeldLock {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

#[test]
fn a_push_finding_the_kept_folder_busy_gates_in_a_throwaway_one() {
    let fixture = fixture_repo();
    let cache = common::tempdir().expect("tempdir");
    let push = Push::cached_in(cache.path());
    let head = head_sha(fixture.path());

    let out = push.run(fixture.path(), &branch_push(&head));
    assert_green(&out, 1);
    let kept = kept_folder(&out);
    let in_use = kept.join("in-use-by-the-other-push");
    std::fs::write(&in_use, "").unwrap();

    let held = HeldLock::on(&PathBuf::from(format!("{}.lock", kept.display())));
    let out = push.run(fixture.path(), &branch_push(&head));
    drop(held);

    assert_green(&out, 1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("another push holds"), "{stdout}");
    let throwaway = gate_folder(&out, THROWAWAY_TAIL).expect("a throwaway folder");
    assert!(!under(&throwaway, &kept_root(cache.path())));
    assert!(
        !throwaway.exists(),
        "the throwaway folder outlived the push"
    );
    assert!(
        in_use.exists(),
        "the busy push cleaned the other push's folder"
    );
    assert!(!common::git_in(fixture.path(), &["worktree", "list"])
        .contains(&throwaway.display().to_string()));
}

#[test]
fn an_index_lock_a_killed_push_left_does_not_stop_the_next() {
    let fixture = fixture_repo();
    let cache = common::tempdir().expect("tempdir");
    let push = Push::cached_in(cache.path());

    let out = push.run(fixture.path(), &branch_push(&head_sha(fixture.path())));
    assert_green(&out, 1);
    let kept = kept_folder(&out);
    let git_dir = common::git_in(&kept, &["rev-parse", "--path-format=absolute", "--git-dir"]);
    std::fs::write(Path::new(&git_dir).join("index.lock"), "").unwrap();

    let second = commit_one_line(fixture.path(), "after a killed push");
    let out = push.run(fixture.path(), &branch_push(&second));

    assert_green(&out, 1);
    assert_eq!(kept_folder(&out), kept);
    assert_eq!(head_sha(&kept), second);
}

#[test]
fn a_kept_worktree_a_killed_push_left_half_added_is_added_again() {
    let fixture = fixture_repo();
    let cache = common::tempdir().expect("tempdir");
    let push = Push::cached_in(cache.path());

    let out = push.run(fixture.path(), &branch_push(&head_sha(fixture.path())));
    assert_green(&out, 1);
    let kept = kept_folder(&out);
    common::git_in(
        fixture.path(),
        &[
            "worktree",
            "lock",
            "--reason",
            "initializing",
            &kept.display().to_string(),
        ],
    );
    std::fs::remove_dir_all(&kept).unwrap();

    let second = commit_one_line(fixture.path(), "after a killed add");
    let out = push.run(fixture.path(), &branch_push(&second));

    assert_green(&out, 1);
    assert_eq!(kept_folder(&out), kept);
    assert_eq!(head_sha(&kept), second);
}

#[test]
fn a_kept_folder_that_is_no_worktree_of_the_clone_is_replaced() {
    let fixture = fixture_repo();
    let cache = common::tempdir().expect("tempdir");
    let push = Push::cached_in(cache.path());

    let out = push.run(fixture.path(), &branch_push(&head_sha(fixture.path())));
    assert_green(&out, 1);
    let kept = kept_folder(&out);
    std::fs::remove_dir_all(&kept).unwrap();
    std::fs::create_dir_all(kept.join("scripts")).unwrap();
    std::fs::write(kept.join("scripts/ci-local.sh"), BROKEN_GATE).unwrap();

    let out = push.run(fixture.path(), &branch_push(&head_sha(fixture.path())));

    assert_green(&out, 1);
    assert_eq!(kept_folder(&out), kept);
    assert_eq!(head_sha(&kept), head_sha(fixture.path()));
}

#[test]
fn each_clone_keeps_its_own_folder_in_the_cache_directory_outside_the_clone() {
    let cache = common::tempdir().expect("tempdir");
    let push = Push::cached_in(cache.path());
    let one = fixture_repo();
    let other = fixture_repo();

    let kept_one = kept_folder(&push.run(one.path(), &branch_push(&head_sha(one.path()))));
    let kept_other = kept_folder(&push.run(other.path(), &branch_push(&head_sha(other.path()))));

    assert_ne!(kept_one, kept_other);
    for (kept, clone) in [(&kept_one, &one), (&kept_other, &other)] {
        assert!(under(kept, &kept_root(cache.path())), "{kept:?}");
        assert!(!under(kept, clone.path()), "{kept:?}");
    }
}

#[test]
fn with_no_xdg_cache_home_the_kept_folder_is_in_home_s_cache() {
    let fixture = fixture_repo();
    let home = common::tempdir().expect("tempdir");
    let unused = common::tempdir().expect("tempdir");
    let push = Push {
        env: vec![("HOME", home.path().into())],
        env_removed: vec!["XDG_CACHE_HOME"],
        ..Push::cached_in(unused.path())
    };

    let out = push.run(fixture.path(), &branch_push(&head_sha(fixture.path())));

    assert_green(&out, 1);
    assert!(under(
        &kept_folder(&out),
        &home.path().join(".cache/rwv/pre-push")
    ));
}

/// Git exports `GIT_DIR` to a hook it runs from a linked worktree, naming
/// that worktree's own git directory.
#[test]
fn a_push_from_a_linked_worktree_with_uncommitted_changes_leaves_that_worktree_untouched() {
    let fixture = fixture_repo();
    let base = head_sha(fixture.path());
    let parent = common::tempdir().expect("tempdir");
    let linked = parent.path().join("linked");
    common::git_in(
        fixture.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "topic",
            &linked.display().to_string(),
        ],
    );
    std::fs::write(linked.join("topic.txt"), "topic\n").unwrap();
    common::git_in(&linked, &["add", "topic.txt"]);
    common::git_in(&linked, &["commit", "-q", "-m", "topic"]);
    let topic = head_sha(&linked);
    std::fs::write(linked.join("topic.txt"), "topic, edited\n").unwrap();
    std::fs::write(linked.join("staged.txt"), "staged\n").unwrap();
    common::git_in(&linked, &["add", "staged.txt"]);
    std::fs::write(linked.join("untracked.txt"), "untracked\n").unwrap();
    let status = common::git_in(&linked, &["status", "--porcelain"]);
    let staged = common::git_in(&linked, &["diff", "--cached"]);
    let unstaged = common::git_in(&linked, &["diff"]);
    let git_dir = common::git_in(
        &linked,
        &["rev-parse", "--path-format=absolute", "--git-dir"],
    );
    let cache = common::tempdir().expect("tempdir");
    let push = Push {
        env: vec![("GIT_DIR", git_dir.into())],
        ..Push::cached_in(cache.path())
    };

    let out = push.run(&linked, &branch_push(&base));

    assert_green(&out, 1);
    assert_eq!(head_sha(&linked), topic);
    assert_eq!(
        common::git_in(&linked, &["symbolic-ref", "HEAD"]),
        "refs/heads/topic"
    );
    assert_eq!(common::git_in(&linked, &["status", "--porcelain"]), status);
    assert_eq!(common::git_in(&linked, &["diff", "--cached"]), staged);
    assert_eq!(common::git_in(&linked, &["diff"]), unstaged);
    assert_eq!(
        std::fs::read_to_string(linked.join("untracked.txt")).unwrap(),
        "untracked\n"
    );
    assert_eq!(head_sha(&kept_folder(&out)), base);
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

fn gate_notes(root: &Path, args: &[&str], stdin: &str) -> String {
    let mut cmd = crate::common::cleared_env::command(root.join("scripts/gate-notes.sh"));
    let mut child = cmd
        .current_dir(root)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("gate-notes.sh runs");
    use std::io::Write;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

const CHEAP_PASSES: &str =
    "passed-kind: fmt\npassed-kind: clippy\npassed-kind: model-build\npassed-kind: doc\npassed-kind: drift\n";

fn tree_of(root: &Path) -> String {
    gate_notes(root, &["tree"], "").trim().to_owned()
}

fn record_from_the_vm(root: &Path, passes: &str) {
    let tree = format!("--tree={}", tree_of(root));
    gate_notes(
        root,
        &[
            "record",
            &tree,
            "--system=vm",
            "--toolchain=pinned",
            "--run=vm run 7",
        ],
        passes,
    );
}

fn asked_from(root: &Path, system: &str, kinds: &[&str]) -> String {
    let system = format!("--system={system}");
    let mut args = vec!["passed", system.as_str()];
    args.extend_from_slice(kinds);
    gate_notes(root, &args, "")
}

#[test]
fn a_push_does_not_run_again_the_kinds_that_passed_on_this_tree() {
    let fixture = fixture_repo();
    let head = head_sha(fixture.path());
    record_from_the_vm(fixture.path(), CHEAP_PASSES);

    let out = run_hook(fixture.path(), &branch_push(&head));

    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(&format!(
            "pre-push: fmt not run on {head}: it passed on this very tree, on vm in vm run 7, at "
        )),
        "{stdout}"
    );
    let runs = stub_cargo_lines(&out);
    assert!(
        runs.iter().any(|r| r.contains("--profile kind-unit")),
        "{runs:?}"
    );
    assert!(
        runs.len() < cargo_runs_of_the_hook_kinds().len(),
        "{runs:?}"
    );
    assert!(
        stdout.lines().last().unwrap().contains(
            "unit ran; fmt,clippy,model-build,doc,drift had passed on the same tree and did not"
        ),
        "{stdout}"
    );
}

#[test]
fn a_push_of_a_tree_with_no_notes_runs_every_kind() {
    let fixture = fixture_repo();
    record_from_the_vm(fixture.path(), CHEAP_PASSES);
    std::fs::write(fixture.path().join("changed.txt"), "x\n").unwrap();
    common::git_in(fixture.path(), &["add", "-A"]);
    common::git_in(fixture.path(), &["commit", "-q", "-m", "another tree"]);
    let head = head_sha(fixture.path());

    let out = run_hook(fixture.path(), &branch_push(&head));

    assert_green(&out, 1);
}

#[test]
fn a_note_of_another_version_or_toolchain_is_no_pass() {
    let fixture = fixture_repo();
    record_from_the_vm(fixture.path(), "passed-kind: fmt\npassed-kind: doc\n");
    assert!(asked_from(fixture.path(), "darwin", &["fmt", "doc"]).starts_with("fmt vm vm_run_7 "));

    let notes = String::from_utf8(
        crate::common::cleared_env::command("git")
            .args(["rev-parse", "--git-common-dir"])
            .current_dir(fixture.path())
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let tree = common::git_in(fixture.path(), &["rev-parse", "HEAD^{tree}"]);
    let dir = fixture
        .path()
        .join(notes.trim())
        .join("gate-passed")
        .join(tree);
    for (kind, from, to) in [
        ("fmt", "version=1", "version=0"),
        ("doc", "toolchain=1.0.0", "toolchain=1.0.1"),
    ] {
        let text = std::fs::read_to_string(dir.join(kind)).unwrap();
        assert!(text.contains(from), "{text}");
        std::fs::write(dir.join(kind), text.replace(from, to)).unwrap();
    }

    assert_eq!(asked_from(fixture.path(), "darwin", &["fmt", "doc"]), "");
}

#[test]
fn a_note_that_cannot_be_read_is_no_pass() {
    let fixture = fixture_repo();
    record_from_the_vm(fixture.path(), "passed-kind: fmt\n");
    let tree = common::git_in(fixture.path(), &["rev-parse", "HEAD^{tree}"]);
    let note = fixture
        .path()
        .join(".git/gate-passed")
        .join(tree)
        .join("fmt");
    std::fs::write(&note, [0xff, 0xfe, 0x00]).unwrap();

    assert_eq!(asked_from(fixture.path(), "darwin", &["fmt"]), "");
    let head = head_sha(fixture.path());
    assert_green(&run_hook(fixture.path(), &branch_push(&head)), 1);
}

#[test]
fn a_unit_pass_on_the_vm_counts_for_a_mac_and_not_for_linux() {
    let fixture = fixture_repo();
    record_from_the_vm(fixture.path(), "passed-kind: unit\npassed-kind: fmt\n");

    assert!(asked_from(fixture.path(), "darwin", &["unit"]).starts_with("unit vm "));
    assert_eq!(asked_from(fixture.path(), "linux", &["unit"]), "");
    assert!(asked_from(fixture.path(), "linux", &["fmt"]).starts_with("fmt vm "));
}

#[test]
fn a_run_that_was_ended_leaves_no_note() {
    let fixture = fixture_repo();
    let tree = format!("--tree={}", tree_of(fixture.path()));
    for exit in ["143", "124"] {
        gate_notes(
            fixture.path(),
            &[
                "record",
                &tree,
                "--system=vm",
                "--toolchain=pinned",
                "--run=r",
                &format!("--exit={exit}"),
            ],
            "passed-kind: fmt\n",
        );
    }
    assert_eq!(asked_from(fixture.path(), "darwin", &["fmt"]), "");

    gate_notes(
        fixture.path(),
        &[
            "record",
            &tree,
            "--system=vm",
            "--toolchain=pinned",
            "--run=r",
            "--exit=1",
        ],
        "passed-kind: fmt\n",
    );
    assert!(asked_from(fixture.path(), "darwin", &["fmt"]).starts_with("fmt vm r "));
}

#[test]
fn a_checkout_with_a_change_or_a_forgotten_file_has_no_tree_to_note() {
    let fixture = fixture_repo();
    assert_eq!(tree_of(fixture.path()).len(), 40);

    std::fs::write(fixture.path().join("x.rs"), "fn x() {}\n").unwrap();
    assert_eq!(tree_of(fixture.path()), "", "an untracked file is a change");
    std::fs::remove_file(fixture.path().join("x.rs")).unwrap();

    std::fs::write(fixture.path().join("Cargo.toml"), "changed\n").unwrap();
    assert_eq!(tree_of(fixture.path()), "", "a tracked change is a change");
}

#[test]
fn a_run_of_another_rust_than_the_pin_is_no_pass() {
    let fixture = fixture_repo();
    let tree = format!("--tree={}", tree_of(fixture.path()));
    gate_notes(
        fixture.path(),
        &[
            "record",
            &tree,
            "--system=darwin",
            "--toolchain=1.0.1",
            "--run=r",
        ],
        "passed-kind: fmt\n",
    );
    assert_eq!(asked_from(fixture.path(), "darwin", &["fmt"]), "");
}

#[test]
fn the_gate_script_notes_what_a_run_made_here_passed() {
    let fixture = fixture_repo();
    let (_stubs, path) = stub_path();
    let out = crate::common::cleared_env::command(fixture.path().join("scripts/ci-local.sh"))
        .current_dir(fixture.path())
        .arg("--kinds=fmt")
        .env("PATH", &path)
        .env("RUSTUP_TOOLCHAIN", "1.0.0")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(asked_from(fixture.path(), "linux", &["fmt"]).starts_with("fmt "));
    assert!(asked_from(fixture.path(), "darwin", &["fmt"]).contains(" ci-local.sh_--kinds=fmt "));
}

const STUB_CARGO_THAT_COMMITS: &str = "#!/bin/sh\n\
if [ \"$1\" = metadata ]; then printf '{\"target_directory\":\"%s/target\"}\\n' \"$PWD\"; exit 0; fi\n\
if [ \"$(git rev-list --count HEAD)\" = 1 ]; then echo x > moved.txt; git add moved.txt; git commit -q -m moved; fi\n\
exit 0\n";

fn gate_in(fixture: &Path, cargo: &str) {
    let (_stubs, path) = stub_path_with(cargo);
    let out = crate::common::cleared_env::command(fixture.join("scripts/ci-local.sh"))
        .current_dir(fixture)
        .arg("--kinds=fmt")
        .env("PATH", &path)
        .env("RUSTUP_TOOLCHAIN", "1.0.0")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn a_commit_made_while_the_gate_runs_leaves_no_note_for_either_tree() {
    let fixture = fixture_repo();
    let before = tree_of(fixture.path());

    gate_in(fixture.path(), STUB_CARGO_THAT_COMMITS);

    let after = tree_of(fixture.path());
    assert_ne!(before, after, "the stub did not commit");
    assert_eq!(asked_from(fixture.path(), "linux", &["fmt"]), "");
    assert_eq!(
        gate_notes(fixture.path(), &["passed", "--commit=HEAD~1", "fmt"], ""),
        ""
    );
}

#[test]
fn a_forgotten_file_leaves_no_note() {
    let fixture = fixture_repo();
    std::fs::write(fixture.path().join("forgotten.rs"), "fn f() {}\n").unwrap();

    gate_in(fixture.path(), STUB_CARGO);

    assert_eq!(asked_from(fixture.path(), "linux", &["fmt"]), "");
}
