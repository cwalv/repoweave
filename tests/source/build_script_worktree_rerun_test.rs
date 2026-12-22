//! `build.rs` pins `cargo:rerun-if-changed` on the checkout's own describe
//! inputs so a dev build's embedded `git describe` tracks the checkout. In a `git
//! worktree` checkout `.git` is a file, not a directory, so a path assumed
//! relative to the crate root can name nothing on disk — and cargo treats a
//! missing `rerun-if-changed` path as permanently dirty, not as "unwatched".
//!
//! The regression is about cargo's fingerprint decision, not about which
//! path `build.rs` prints: a build script that prints a *resolved-looking*
//! path which still doesn't exist reproduces the same bug while passing any
//! check of the emitted directive. So this builds a real worktree checkout
//! twice and reads cargo's own Fresh/Dirty verdict.

use std::path::Path;
use std::process::Output;

use crate::common;

/// The crate's own `build.rs`, so a regression in the shipped script fails
/// this test without a second copy to keep in sync.
const BUILD_RS: &str = include_str!("../../build.rs");
const BUILD_DESCRIBE_RS: &str = include_str!("../../build_describe.rs");

/// A from-scratch crate carrying the real `build.rs` and nothing else, so a
/// build exercises that script without pulling in `repoweave`'s own
/// dependency graph.
fn write_probe_crate(dir: &Path) {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"buildrs-worktree-probe\"\nversion = \"0.0.0\"\n\
         edition = \"2021\"\nbuild = \"build.rs\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/lib.rs"), "").unwrap();
    std::fs::write(dir.join("build.rs"), BUILD_RS).unwrap();
    std::fs::write(dir.join("build_describe.rs"), BUILD_DESCRIBE_RS).unwrap();
}

/// `cargo build -v` in `dir`, isolated to `target_dir` so it cannot collide
/// with the target directory the test binary itself was built into.
fn cargo_build_verbose(dir: &Path, target_dir: &Path) -> Output {
    crate::common::cleared_env::command("cargo")
        .args(["build", "-v"])
        .current_dir(dir)
        .env("CARGO_TARGET_DIR", target_dir)
        .output()
        .expect("cargo build failed to start")
}

/// Build twice with no changes in between in a worktree checkout, then move
/// HEAD and build a third time.
///
/// The middle build is the regression pin: it must come back Fresh. The
/// third is the control — without it, a `build.rs` that dropped the git
/// pins entirely (rather than resolving them) would also make the middle
/// build pass, for the wrong reason.
#[test]
fn build_script_rerun_survives_a_worktree_checkout() {
    let root = common::tempdir().expect("tempdir");
    let main = root.path().join("main");
    write_probe_crate(&main);
    common::git_in(&main, &["init", "-q"]);
    common::git_in(&main, &["add", "-A"]);
    common::git_in(&main, &["commit", "-q", "-m", "init"]);

    let worktree = root.path().join("worktree");
    common::git_in(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            worktree.to_str().unwrap(),
            "-b",
            "probe",
        ],
    );
    assert!(
        !worktree.join(".git").is_dir(),
        "fixture bug: {} is not a worktree checkout (.git is a directory, not a file)",
        worktree.display()
    );

    let target_dir = root.path().join("target");
    let populate = cargo_build_verbose(&worktree, &target_dir);
    assert!(
        populate.status.success(),
        "populating build failed:\n{}",
        String::from_utf8_lossy(&populate.stderr)
    );

    let unchanged = cargo_build_verbose(&worktree, &target_dir);
    assert!(
        unchanged.status.success(),
        "unchanged build failed:\n{}",
        String::from_utf8_lossy(&unchanged.stderr)
    );
    let unchanged_log = String::from_utf8_lossy(&unchanged.stderr);
    assert!(
        unchanged_log.contains("Fresh buildrs-worktree-probe"),
        "second build should find the crate Fresh (fingerprint clean) in a \
         worktree checkout; got:\n{unchanged_log}"
    );
    assert!(
        !unchanged_log.contains("build-script-build`"),
        "second build re-ran the build script with no source change — the \
         git rerun-if-changed pin is watching a path that does not exist in \
         this worktree checkout:\n{unchanged_log}"
    );

    let sibling = root.path().join("sibling");
    common::git_in(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            sibling.to_str().unwrap(),
            "-b",
            "sibling",
        ],
    );
    std::fs::write(sibling.join("sibling-marker"), "").unwrap();
    common::git_in(&sibling, &["add", "-A"]);
    common::git_in(
        &sibling,
        &["commit", "-q", "-m", "sibling moves its branch"],
    );
    common::git_in(&main, &["branch", "elsewhere"]);
    common::git_in(&main, &["update-ref", "refs/rwv/probe", "HEAD"]);
    let after_sibling = cargo_build_verbose(&worktree, &target_dir);
    assert!(
        after_sibling.status.success(),
        "post-sibling build failed:\n{}",
        String::from_utf8_lossy(&after_sibling.stderr)
    );
    let after_sibling_log = String::from_utf8_lossy(&after_sibling.stderr);
    assert!(
        after_sibling_log.contains("Fresh buildrs-worktree-probe")
            && !after_sibling_log.contains("build-script-build`"),
        "a commit, branch or refs/rwv write in a sibling worktree re-ran this \
         worktree's build script:\n{after_sibling_log}"
    );

    std::fs::write(worktree.join("marker"), "").unwrap();
    common::git_in(&worktree, &["add", "-A"]);
    common::git_in(&worktree, &["commit", "-q", "-m", "move head"]);

    let after_commit = cargo_build_verbose(&worktree, &target_dir);
    assert!(
        after_commit.status.success(),
        "post-commit build failed:\n{}",
        String::from_utf8_lossy(&after_commit.stderr)
    );
    let after_commit_log = String::from_utf8_lossy(&after_commit.stderr);
    assert!(
        after_commit_log.contains("build-script-build`"),
        "control failed: moving HEAD in the worktree should still re-run the \
         build script — if it doesn't, the fix stopped watching real git \
         state instead of resolving the path:\n{after_commit_log}"
    );
}

/// The `RWV_GIT_DESCRIBE` value the build script of the crate at `dir` sets,
/// read from the environment cargo's `-vv` log shows the crate compiled with.
fn described(dir: &Path, target_dir: &Path) -> Option<String> {
    let out = crate::common::cleared_env::command("cargo")
        .args(["build", "-vv"])
        .current_dir(dir)
        .env("CARGO_TARGET_DIR", target_dir)
        .output()
        .expect("cargo build failed to start");
    let log = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "probe build failed:\n{log}");
    log.lines()
        .find_map(|line| line.split(" RWV_GIT_DESCRIBE=").nth(1))
        .and_then(|rest| rest.split_whitespace().next())
        // cargo on Windows prints each variable as `set NAME=value&&`.
        .map(|value| value.trim_end_matches("&&").to_owned())
}

/// A source archive unpacked inside some other checkout is not that
/// checkout: the build embeds no describe at all rather than the enclosing
/// repository's. The same crate as its own repository is described, so the
/// script still reads git where it should.
#[test]
fn a_crate_inside_an_enclosing_repository_is_not_described_as_it() {
    let root = common::tempdir().expect("tempdir");
    let enclosing = root.path().join("enclosing");
    std::fs::create_dir_all(&enclosing).unwrap();
    common::git_in(&enclosing, &["init", "-q"]);
    std::fs::write(enclosing.join("README"), "outer\n").unwrap();
    common::git_in(&enclosing, &["add", "-A"]);
    common::git_in(&enclosing, &["commit", "-q", "-m", "outer"]);
    common::git_in(&enclosing, &["tag", "outer-tag"]);
    let unpacked = enclosing.join("vendor").join("probe");
    write_probe_crate(&unpacked);

    assert_eq!(
        described(&unpacked, &root.path().join("target-unpacked")),
        None,
        "an unpacked source tree must not take the enclosing repository's describe"
    );

    let own = root.path().join("own");
    write_probe_crate(&own);
    common::git_in(&own, &["init", "-q"]);
    common::git_in(&own, &["add", "-A"]);
    common::git_in(&own, &["commit", "-q", "-m", "init"]);
    common::git_in(&own, &["tag", "own-tag"]);
    assert_eq!(
        described(&own, &root.path().join("target-own")).as_deref(),
        Some("own-tag")
    );
}
