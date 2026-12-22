//! Regression test for the *cost* of `rwv doctor`'s per-worktree drift scan,
//! at workspace shapes that reproduce the scan's O(workweaves x repos)
//! access pattern: many workweaves, each materializing every manifest repo.
//!
//! ## Structural license
//!
//! A direct behavioral assertion would time `rwv doctor --all` and bound
//! the elapsed-wall-clock ratio between two scales. That is not usable on a
//! host running concurrent, unrelated load — contention noise swamps the
//! signal at the scale a fixture can afford to build, so no behavioral
//! assertion on elapsed time can reliably distinguish linear from
//! quadratic scaling here. Counting `git` subprocess invocations is the
//! licensed stand-in: it is a property of the code path an input takes,
//! invariant to host speed or load, so doubling the workspace doubles the
//! count on a saturated runner exactly as it does on an idle laptop.
//!
//! ## Scope
//!
//! Two independent sweeps below, each holding one factor of the product
//! fixed and doubling the other: workweave count (repos fixed) and repo
//! count (workweaves fixed). Neither sweep varies both factors at once, so
//! a regression quadratic in the *product* of workweaves and repos —
//! rather than in either factor alone — is invisible to both. Scales below
//! either sweep's smaller measurement are also unsampled.
//!
//! SKIPPED ON WINDOWS. The counting instrument is a `#!/bin/sh` `git` shim
//! placed on `PATH` and made discoverable with a mode bit; Windows has
//! neither `sh` nor the executable-bit convention `which` needs to find it
//! there. `windows-check` still compiles this file — it is absent from that
//! job the same way any `#[cfg(unix)]`-skipped test is, which is not a gap
//! particular to this one.

#![cfg(unix)]

use crate::common;

use std::fs;
use std::path::{Path, PathBuf};

/// Create a primary workspace with `n_repos` manifest entries and `n_ww`
/// workweaves that each materialize every repo as a worktree.
///
/// Workspace layout:
///   <root>/projects/app/rwv.toml
///   <root>/github/acme/repoN          (N = 0..n_repos)
///   <root>/.workweaves/app--wkK/      (K = 0..n_ww)
///       └─ github/acme/repoN          (worktree on branch wkK/main)
///       └─ .rwv-workweave             (marker)
fn build_large_workspace(parent: &Path, n_repos: usize, n_ww: usize) -> PathBuf {
    let root = parent.join("ws");
    std::fs::create_dir_all(root.join("projects/app")).unwrap();
    std::fs::create_dir_all(root.join("github/acme")).unwrap();
    std::fs::create_dir_all(parent.join(".workweaves")).unwrap();

    // --- Real source repos under the primary registry ---
    let mut manifest = String::from("[repositories]\n");
    for r in 0..n_repos {
        let repo_path = format!("github/acme/repo{r}");
        let abs = root.join(&repo_path);
        std::fs::create_dir_all(&abs).unwrap();
        common::git_in(&abs, &["init", "--initial-branch=main"]);
        std::fs::write(abs.join("README.md"), format!("repo{r}\n")).unwrap();
        common::git_in(&abs, &["add", "."]);
        common::git_in(&abs, &["commit", "-m", "initial"]);

        manifest.push_str(&format!(
            "[repositories.\"{repo_path}\"]\ntype = \"git\"\nurl = \"file://{}\"\nbranch = \"main\"\nrole = \"owned\"\n",
            common::url_path(&abs)
        ));
    }
    std::fs::write(root.join("projects/app/rwv.toml"), manifest).unwrap();

    // --- Workweaves, each materializing every repo via `git worktree add` ---
    let primary_canon = repoweave::path_spelling::resolve(&root).unwrap();
    for k in 0..n_ww {
        let ww_dir = parent.join(".workweaves").join(format!("app--wk{k}"));
        std::fs::create_dir_all(ww_dir.join("github/acme")).unwrap();

        for r in 0..n_repos {
            let repo_path = format!("github/acme/repo{r}");
            let src = root.join(&repo_path);
            let dst = ww_dir.join(&repo_path);
            common::git_in(
                &src,
                &[
                    "worktree",
                    "add",
                    "-b",
                    &format!("wk{k}/main"),
                    &dst.to_string_lossy(),
                ],
            );
        }

        let marker = common::workweave_marker(
            &primary_canon,
            "app",
            &common::workweave_name_of(&ww_dir),
            &primary_canon,
        );
        std::fs::write(ww_dir.join(".rwv-workweave"), marker).unwrap();
    }

    for r in 0..n_repos {
        let listed = common::git_in(
            root.join(format!("github/acme/repo{r}")),
            &["worktree", "list", "--porcelain"],
        );
        assert_eq!(
            listed
                .lines()
                .filter(|line| line.starts_with("worktree "))
                .count(),
            n_ww + 1,
            "repo{r} has a checkout in the primary and in each workweave"
        );
    }

    root
}

/// A `PATH` entry providing a `git` that records one marker file per
/// invocation, then execs the real binary at an absolute path baked into the
/// shim script — so it never has to re-search `PATH` and can never recurse
/// into itself. Each invocation's marker gets a name from `mktemp`, which
/// hands out distinct names under concurrent callers without any locking on
/// this side.
struct CountingGitShim {
    dir: tempfile::TempDir,
    markers: PathBuf,
}

impl CountingGitShim {
    fn install(real_git: &Path) -> Self {
        let dir = common::tempdir().unwrap();
        let markers = dir.path().join("markers");
        fs::create_dir_all(&markers).unwrap();

        let script_path = dir.path().join("git");
        common::write_executable(
            &script_path,
            format!(
                "#!/bin/sh\nmktemp '{markers}/call.XXXXXX' >/dev/null\nexec '{real_git}' \"$@\"\n",
                markers = markers.display(),
                real_git = real_git.display(),
            ),
        );

        Self { dir, markers }
    }

    fn path_entry(&self) -> &Path {
        self.dir.path()
    }

    fn call_count(&self) -> usize {
        fs::read_dir(&self.markers).unwrap().count()
    }
}

/// Run `rwv doctor --all` against `root` with every `git` subprocess it
/// spawns routed through a fresh [`CountingGitShim`], and return the call
/// count alongside elapsed wall time (reported, not asserted on — see the
/// module doc for why).
fn scan_and_count_git_calls(root: &Path, real_git: &Path) -> (usize, std::time::Duration) {
    let shim = CountingGitShim::install(real_git);
    // The shim itself is a `#!/bin/sh` script that calls `mktemp`, so it
    // needs a real PATH behind it — only prepended, so `Command::new("git")`
    // still finds the shim first.
    let outer_path = std::env::var("PATH").unwrap_or_default();
    let shimmed_path = format!("{}:{outer_path}", shim.path_entry().display());

    let start = std::time::Instant::now();
    common::rwv()
        .args(["-C", &root.to_string_lossy(), "doctor", "--all"])
        .env("PATH", shimmed_path)
        .output()
        .expect("rwv doctor should run to completion");
    let elapsed = start.elapsed();

    (shim.call_count(), elapsed)
}

/// Assert a linear-growth bound (the count does not more than triple when
/// `axis`'s count doubles, well under the ~4x a quadratic scan in `axis`
/// would produce) on a pair of measurements from the same sweep. The fixture
/// asserts its own shape as it builds, so a ratio over a fixture that did
/// not build cannot pass; a scan that ran no git at all is no measurement.
fn assert_linear_in_swept_factor(count1: usize, count2: usize, axis: &str) {
    assert!(
        count1 > 0,
        "no git calls at the smaller {axis} scale: the scan did not run"
    );

    let ratio = count2 as f64 / count1 as f64;
    assert!(
        ratio < 3.0,
        "git call count more than tripled ({count1} -> {count2}, ratio {ratio:.2}) when \
         {axis} count only doubled; the scan is no longer linear in {axis} count"
    );
}

/// `rwv doctor --all`'s `git` invocation count grows linearly, not
/// quadratically, with WORKWEAVE count — repos held fixed. See the module
/// doc for why call count stands in for elapsed time, and for what this
/// sweep (paired with its repo-count sibling below) does not cover.
#[test]
fn doctor_scan_git_call_count_stays_linear_in_workspace_size() {
    let n_repos: usize = 5;
    let n1_ww: usize = 20;
    let n2_ww: usize = 40;

    let real_git = which::which("git").expect("git must be resolvable on PATH for this test");

    let tmp1 = common::tempdir().unwrap();
    let root1 = build_large_workspace(tmp1.path(), n_repos, n1_ww);
    let tmp2 = common::tempdir().unwrap();
    let root2 = build_large_workspace(tmp2.path(), n_repos, n2_ww);

    let (count1, elapsed1) = scan_and_count_git_calls(&root1, &real_git);
    let (count2, elapsed2) = scan_and_count_git_calls(&root2, &real_git);

    eprintln!(
        "doctor scan git calls: {n1_ww}x{n_repos} -> {count1} calls in {elapsed1:?}; \
         {n2_ww}x{n_repos} -> {count2} calls in {elapsed2:?}"
    );

    assert_linear_in_swept_factor(count1, count2, "workweave");
}

/// `rwv doctor --all`'s `git` invocation count grows linearly, not
/// quadratically, with REPO count — workweave count held fixed. The axis
/// the sibling test above does not sweep: a regression quadratic in repo
/// count alone would pass that test's ratio check unchanged.
#[test]
fn doctor_scan_git_call_count_stays_linear_in_repo_count() {
    let n_ww: usize = 10;
    let n1_repos: usize = 10;
    let n2_repos: usize = 20;

    let real_git = which::which("git").expect("git must be resolvable on PATH for this test");

    let tmp1 = common::tempdir().unwrap();
    let root1 = build_large_workspace(tmp1.path(), n1_repos, n_ww);
    let tmp2 = common::tempdir().unwrap();
    let root2 = build_large_workspace(tmp2.path(), n2_repos, n_ww);

    let (count1, elapsed1) = scan_and_count_git_calls(&root1, &real_git);
    let (count2, elapsed2) = scan_and_count_git_calls(&root2, &real_git);

    eprintln!(
        "doctor scan git calls: {n_ww}x{n1_repos} -> {count1} calls in {elapsed1:?}; \
         {n_ww}x{n2_repos} -> {count2} calls in {elapsed2:?}"
    );

    assert_linear_in_swept_factor(count1, count2, "repo");
}
