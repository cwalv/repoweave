//! What `rwv land` does with a member checkout that differs from its HEAD.
//!
//! A checkout whose branch was moved forward by something outside it holds
//! the old tip's files and index entries: that is drift, and the landing
//! refreshes it file by file, reporting each file. Any other difference is an
//! uncommitted edit, and the landing refuses it as `edits` dirty, leaving it
//! exactly as it was. The five edit shapes below each hold only content some
//! commit already has, which is what makes them look like drift to a check
//! that reads content alone.
//!
//! The fixture is a primary weave and a workweave whose member and project
//! checkouts are worktrees of the primary's. `lib`'s history is `init`
//! (README.md), `one` (notes.txt "one") and `two` (notes.txt "two"), which both
//! workspaces start at; the workweave then commits `feature.txt`, so the
//! landing moves `lib` in the primary.

use repoweave::diagnosis::State;
use std::path::{Path, PathBuf};

use crate::common;

const LIB: &str = "github/acme/lib";
const PROJECT: &str = "app";

struct Fixture {
    _tmp: tempfile::TempDir,
    primary: PathBuf,
    primary_lib: PathBuf,
    primary_project: PathBuf,
    ww: PathBuf,
    ww_lib: PathBuf,
    scratch: PathBuf,
}

fn commit_file(repo: &Path, file: &str, content: &str, msg: &str) -> String {
    std::fs::write(repo.join(file), content).unwrap();
    common::git_in(repo, &["add", file]);
    common::git_in(repo, &["commit", "-q", "-m", msg]);
    common::git_in(repo, &["rev-parse", "HEAD"])
}

fn init_repo(path: &Path) {
    init_repo_with(path, &[]);
}

fn init_repo_with(path: &Path, init: &[&str]) {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &[&["init", "-q", "-b", "main"], init].concat());
    common::git_in(path, &["config", "user.email", "test@test.com"]);
    common::git_in(path, &["config", "user.name", "Test"]);
    common::git_in(path, &["config", "core.autocrlf", "false"]);
}

fn fixture() -> Fixture {
    fixture_with_lib_config(&[])
}

fn fixture_with_lib_config(config: &[(&str, &str)]) -> Fixture {
    fixture_with_lib(&[], config)
}

fn fixture_with_lib(init: &[&str], config: &[(&str, &str)]) -> Fixture {
    let tmp = common::tempdir().unwrap();
    let primary = tmp.path().join("primary");
    let primary_lib = common::under(&primary, LIB);
    init_repo_with(&primary_lib, init);
    for (key, value) in config {
        common::git_in(&primary_lib, &["config", key, value]);
    }
    commit_file(&primary_lib, "README.md", "init\n", "init");
    commit_file(&primary_lib, "notes.txt", "one\n", "one");
    commit_file(&primary_lib, "spare.txt", "two\n", "spare");
    let two = commit_file(&primary_lib, "notes.txt", "two\n", "two");

    let primary_project = primary.join("projects").join(PROJECT);
    init_repo(&primary_project);
    common::set_up_lock_driver(&primary_project);
    let url = common::file_url(&primary_lib);
    std::fs::write(
        primary_project.join("rwv.toml"),
        format!(
            "history = \"linear\"\n[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\n\
             role = \"owned\"\n"
        ),
    )
    .unwrap();
    common::fixture_lock(&primary_project, &[(LIB, &url, &two)]);
    common::git_in(
        &primary_project,
        &["add", ".gitattributes", "rwv.toml", "rwv.lock"],
    );
    common::git_in(&primary_project, &["commit", "-q", "-m", "lock: initial"]);
    common::record_trunk(&primary_project);
    std::fs::write(primary.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();

    let ww = tmp.path().join("ww");
    std::fs::create_dir_all(ww.join("github/acme")).unwrap();
    std::fs::create_dir_all(ww.join("projects")).unwrap();
    let ww_lib = common::under(&ww, LIB);
    common::git_in(
        &primary_lib,
        &[
            "worktree",
            "add",
            "-q",
            ww_lib.to_str().unwrap(),
            "-b",
            "ww/project",
        ],
    );
    let ww_project = ww.join("projects").join(PROJECT);
    common::git_in(
        &primary_project,
        &[
            "worktree",
            "add",
            "-q",
            ww_project.to_str().unwrap(),
            "-b",
            "ww/project",
        ],
    );
    common::record_feature(&primary_project, "ww/project", "main");
    std::fs::write(ww.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    commit_file(&ww_lib, "feature.txt", "feature\n", "feature");

    let scratch = tmp.path().join("scratch");
    Fixture {
        _tmp: tmp,
        primary,
        primary_lib,
        primary_project,
        ww,
        ww_lib,
        scratch,
    }
}

impl Fixture {
    /// Moves `branch` forward by one commit writing `file`, from a checkout of
    /// its own: neither workspace's checkout takes part, as when another
    /// worktree of the same store moves a branch one of them has checked out.
    fn move_from_elsewhere(&self, branch: &str, file: &str, content: &str) -> String {
        let elsewhere = self.scratch.join(branch.replace('/', "-"));
        common::git_in(
            &self.primary_lib,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                elsewhere.to_str().unwrap(),
                branch,
            ],
        );
        let moved = commit_file(&elsewhere, file, content, "moved elsewhere");
        common::git_in(
            &elsewhere,
            &["update-ref", &format!("refs/heads/{branch}"), &moved],
        );
        common::git_in(
            &self.primary_lib,
            &["worktree", "remove", elsewhere.to_str().unwrap()],
        );
        moved
    }

    /// Moves `branch` forward by one commit that `change` makes in a checkout
    /// of its own, as [`Fixture::move_from_elsewhere`] does.
    fn move_with(&self, branch: &str, change: impl FnOnce(&Path)) -> String {
        let elsewhere = self.scratch.join(branch.replace('/', "-"));
        common::git_in(
            &self.primary_lib,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                elsewhere.to_str().unwrap(),
                branch,
            ],
        );
        change(&elsewhere);
        common::git_in(&elsewhere, &["add", "-A"]);
        common::git_in(&elsewhere, &["commit", "-q", "-m", "moved elsewhere"]);
        let moved = common::git_in(&elsewhere, &["rev-parse", "HEAD"]);
        common::git_in(
            &elsewhere,
            &["update-ref", &format!("refs/heads/{branch}"), &moved],
        );
        common::git_in(
            &self.primary_lib,
            &["worktree", "remove", elsewhere.to_str().unwrap()],
        );
        moved
    }

    /// Records `sha` as the primary's pin for `lib`, as the operator who
    /// moved `main` would before landing onto it.
    fn pin_primary(&self, sha: &str) {
        let url = common::file_url(&self.primary_lib);
        common::fixture_lock(&self.primary_project, &[(LIB, &url, sha)]);
        common::git_in(
            &self.primary_project,
            &["commit", "-q", "-am", "lock: moved"],
        );
    }
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Everything about a checkout an edit could live in: what git reports
/// against HEAD and the index, and each file's bytes and mode.
fn snapshot(repo: &Path) -> String {
    let mut out = String::new();
    for args in [
        &["status", "--porcelain=v1", "--untracked-files=all"][..],
        &["diff", "--cached", "--raw"][..],
        &["diff", "--raw"][..],
        &["rev-parse", "HEAD"][..],
    ] {
        out.push_str(&common::git_in(repo, args));
        out.push('\n');
    }
    for file in ["README.md", "notes.txt", "feature.txt"] {
        let path = repo.join(file);
        out.push_str(&format!("{file}: {:?}", read(&path)));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).map(|m| m.permissions().mode() & 0o111);
            out.push_str(&format!(" exec {:?}", mode.ok()));
        }
        out.push('\n');
    }
    out
}

/// An uncommitted change whose content some commit already holds.
#[derive(Debug, Clone, Copy)]
enum Shape {
    /// A tracked file deleted.
    Deleted,
    /// A file returned to its content of an earlier commit.
    Reverted,
    /// `git revert --no-commit HEAD`, staged: the index holds the parent's tree.
    StagedRevert,
    /// One tracked file copied over another.
    Copied,
    /// A tracked file made executable.
    #[cfg(unix)]
    ModeChanged,
}

impl Shape {
    fn apply(self, repo: &Path) {
        match self {
            Shape::Deleted => std::fs::remove_file(repo.join("README.md")).unwrap(),
            Shape::Reverted => std::fs::write(repo.join("notes.txt"), "one\n").unwrap(),
            Shape::StagedRevert => {
                common::git_in(repo, &["revert", "--no-commit", "HEAD"]);
            }
            Shape::Copied => {
                std::fs::copy(repo.join("README.md"), repo.join("notes.txt")).unwrap();
            }
            #[cfg(unix)]
            Shape::ModeChanged => {
                use std::os::unix::fs::PermissionsExt;
                let path = repo.join("notes.txt");
                let mut perms = std::fs::metadata(&path).unwrap().permissions();
                perms.set_mode(perms.mode() | 0o111);
                std::fs::set_permissions(&path, perms).unwrap();
            }
        }
        assert!(
            !common::git_in(repo, &["status", "--porcelain", "--untracked-files=no"]).is_empty(),
            "{self:?} left {} clean, so this tests nothing",
            repo.display()
        );
    }
}

/// The landing refuses `checkout`'s edit as uncommitted work and leaves the
/// checkout, and the primary's `lib`, exactly as they were.
fn refuses_and_keeps(f: &Fixture, shape: Shape, checkout: &Path) {
    shape.apply(checkout);
    let before = snapshot(checkout);
    let primary_lib_head = common::git_in(&f.primary_lib, &["rev-parse", "HEAD"]);

    let out = common::cli::run(&["land"], &f.ww);

    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if stderr.contains("edits mid-operation") {
        common::cli::refused(&out, State::EditsMidOperation);
    } else {
        common::cli::refused(&out, State::EditsDirty);
    }
    assert!(
        !stderr.contains("refreshed"),
        "{shape:?} is an edit, and nothing of it may be refreshed:\n{stderr}"
    );
    assert_eq!(
        snapshot(checkout),
        before,
        "{shape:?}: the refused landing changed the checkout holding the edit:\n{stderr}"
    );
    assert_eq!(
        common::git_in(&f.primary_lib, &["rev-parse", "HEAD"]),
        primary_lib_head,
        "a refused landing moves nothing"
    );
}

/// `rwv land` in the primary, on `main`, which lands into nothing: the
/// landing refuses before it claims any workspace, judging the source's
/// edits beside that refusal, and writes nothing to the checkout.
fn refuses_early_and_keeps(f: &Fixture, shape: Shape) {
    shape.apply(&f.primary_lib);
    let before = snapshot(&f.primary_lib);

    let out = common::cli::run(&["land"], &f.primary);

    let stderr = common::cli::refused(&out, State::TargetNoTarget);
    assert!(
        stderr.contains("edits dirty") || stderr.contains("edits mid-operation"),
        "{shape:?} is judged an edit beside the refusal:\n{stderr}"
    );
    assert!(!stderr.contains("refreshed"), "{stderr}");
    assert_eq!(
        snapshot(&f.primary_lib),
        before,
        "{shape:?}: a landing refused before its claim changed the checkout:\n{stderr}"
    );
}

macro_rules! edit_shapes {
    ($($source:ident, $target:ident, $early:ident: $shape:expr;)*) => {$(
        #[test]
        fn $source() {
            let f = fixture();
            refuses_and_keeps(&f, $shape, &f.ww_lib.clone());
        }

        #[test]
        fn $target() {
            let f = fixture();
            refuses_and_keeps(&f, $shape, &f.primary_lib.clone());
        }

        #[test]
        fn $early() {
            refuses_early_and_keeps(&fixture(), $shape);
        }
    )*};
}

edit_shapes! {
    a_deleted_file_in_the_source_is_an_edit,
    a_deleted_file_in_the_target_is_an_edit,
    a_deleted_file_survives_a_landing_refused_early: Shape::Deleted;
    a_file_returned_to_an_earlier_version_in_the_source_is_an_edit,
    a_file_returned_to_an_earlier_version_in_the_target_is_an_edit,
    a_file_returned_to_an_earlier_version_survives_a_landing_refused_early: Shape::Reverted;
    a_staged_revert_in_the_source_is_an_edit,
    a_staged_revert_in_the_target_is_an_edit,
    a_staged_revert_survives_a_landing_refused_early: Shape::StagedRevert;
    a_copied_file_in_the_source_is_an_edit,
    a_copied_file_in_the_target_is_an_edit,
    a_copied_file_survives_a_landing_refused_early: Shape::Copied;
}

#[cfg(unix)]
edit_shapes! {
    a_mode_change_in_the_source_is_an_edit,
    a_mode_change_in_the_target_is_an_edit,
    a_mode_change_survives_a_landing_refused_early: Shape::ModeChanged;
}

/// Drift too is left alone by a landing refused before its claim: it is
/// judged as the dirt it looks like, and refreshed only by a landing that
/// goes ahead.
#[test]
fn drift_survives_a_landing_refused_early() {
    let f = fixture();
    f.move_from_elsewhere("main", "notes.txt", "three\n");
    let before = snapshot(&f.primary_lib);

    let out = common::cli::run(&["land"], &f.primary);

    let stderr = common::cli::refused(&out, State::TargetNoTarget);
    assert!(!stderr.contains("refreshed"), "{stderr}");
    assert_eq!(snapshot(&f.primary_lib), before, "{stderr}");
}

/// The control the edit shapes stand on: with no edit the fixture lands.
#[test]
fn a_clean_workweave_lands() {
    let f = fixture();
    common::cli::succeed(&["land"], &f.ww);
    assert_eq!(
        read(&f.primary_lib.join("feature.txt")).as_deref(),
        Some("feature\n")
    );
}

/// The source's branch moved under its checkout, changing a file it already
/// had: the stale file is refreshed, reported, and the landing carries the
/// moved content.
#[test]
fn drift_changing_a_file_in_the_source_is_refreshed() {
    let f = fixture();
    let moved = f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    assert_eq!(
        common::git_in(&f.ww_lib, &["diff", "--cached", "--name-status"]),
        "M\tnotes.txt",
        "the drift must show a changed file, so the content path is what is tested"
    );

    let out = common::cli::succeed(&["land"], &f.ww);

    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        stderr.contains("refreshed drift") && stderr.contains("notes.txt"),
        "the refresh is reported with its file:\n{stderr}"
    );
    assert_eq!(
        read(&f.ww_lib.join("notes.txt")).as_deref(),
        Some("three\n")
    );
    assert_eq!(
        common::git_in(&f.ww_lib, &["status", "--porcelain"]),
        "",
        "the refresh leaves the source's checkout clean"
    );
    assert_eq!(
        common::git_in(&f.primary_lib, &["rev-parse", "HEAD"]),
        moved
    );
    assert_eq!(
        read(&f.primary_lib.join("notes.txt")).as_deref(),
        Some("three\n")
    );
}

/// The target's branch moved under the primary's checkout: the landing
/// refreshes that checkout and fast-forwards it, where a dirt check alone
/// would refuse it as edits.
#[test]
fn drift_in_the_target_is_refreshed_and_the_landing_proceeds() {
    let f = fixture();
    let moved = f.move_from_elsewhere("main", "notes.txt", "three\n");
    f.pin_primary(&moved);
    assert_eq!(
        common::git_in(&f.primary_lib, &["diff", "--cached", "--name-status"]),
        "M\tnotes.txt"
    );

    let out = common::cli::succeed(&["land", "--history", "linear"], &f.ww);

    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        stderr.contains("refreshed drift") && stderr.contains("notes.txt"),
        "the target's refresh is reported with its file:\n{stderr}"
    );
    assert_eq!(
        read(&f.primary_lib.join("notes.txt")).as_deref(),
        Some("three\n")
    );
    assert_eq!(
        read(&f.primary_lib.join("feature.txt")).as_deref(),
        Some("feature\n")
    );
    assert_eq!(
        common::git_in(&f.primary_lib, &["status", "--porcelain"]),
        ""
    );
}

/// Drift in one file beside an edit in a file the move did not touch: the
/// edit alone is refused, and the drifted file is refreshed so that the
/// commit the refusal offers cannot commit the move's reverse.
#[test]
fn drift_beside_an_edit_refuses_the_edit_alone() {
    let f = fixture();
    std::fs::write(f.ww_lib.join("README.md"), "edited\n").unwrap();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");

    let out = common::cli::run(&["land"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsDirty);
    let listing: Vec<&str> = stderr
        .lines()
        .skip_while(|l| !l.ends_with("edits dirty"))
        .take_while(|l| !l.trim().is_empty())
        .collect();
    assert!(
        listing.iter().any(|l| l.contains("README.md"))
            && !listing.iter().any(|l| l.contains("notes.txt")),
        "the edits listing names the edit and not the drift: {listing:?}\n{stderr}"
    );
    assert!(
        stderr.contains("refreshed drift") && stderr.contains("notes.txt"),
        "{stderr}"
    );
    assert_eq!(
        read(&f.ww_lib.join("README.md")).as_deref(),
        Some("edited\n")
    );
    assert_eq!(
        read(&f.ww_lib.join("notes.txt")).as_deref(),
        Some("three\n")
    );
    assert_eq!(
        common::git_in(&f.ww_lib, &["status", "--porcelain"]),
        "M README.md",
        "only the edit is left, unstaged"
    );
}

/// A landing refused on a checkout other than the drifted one changes
/// nothing: the drift waits for a landing that proceeds.
#[test]
fn drift_is_left_alone_when_another_checkout_refuses() {
    let f = fixture();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    let manifest = f.primary_project.join("rwv.toml");
    let mut text = std::fs::read_to_string(&manifest).unwrap();
    text.push_str("# scratch\n");
    std::fs::write(&manifest, text).unwrap();
    let before = snapshot(&f.ww_lib);

    let out = common::cli::run(&["land"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsDirty);
    assert!(!stderr.contains("refreshed"), "{stderr}");
    assert_eq!(snapshot(&f.ww_lib), before, "{stderr}");
}

/// `--json` names each refreshed file, with the checkout and the move.
#[test]
fn json_carries_what_was_refreshed() {
    let f = fixture();
    let moved = f.move_from_elsewhere("main", "notes.txt", "three\n");
    f.pin_primary(&moved);

    let out = common::cli::succeed(&["land", "--history", "linear", "--json"], &f.ww);

    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let refreshed: Vec<&serde_json::Value> = json["reports"]
        .as_array()
        .expect("a `reports` array")
        .iter()
        .filter(|r| r["kind"] == "refreshed")
        .collect();
    assert_eq!(refreshed.len(), 1, "{json:#}");
    let entry = refreshed[0];
    assert_eq!(entry["path"], LIB, "{json:#}");
    assert_eq!(
        entry["absolute_path"].as_str().map(PathBuf::from),
        Some(repoweave::path_spelling::resolve(&f.primary_lib).unwrap()),
        "{json:#}"
    );
    assert_eq!(entry["moved_to"], moved.as_str(), "{json:#}");
    assert_eq!(entry["wrote"], serde_json::json!(["notes.txt"]), "{json:#}");
}

// ---------------------------------------------------------------------------
// Edits in a checkout whose branch really moved under it
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Source,
    Target,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// The branch moved under the checkout and nothing has refreshed it.
    Drifted,
    /// As `Drifted`, then a refused landing refreshed the checkout.
    Refreshed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Staging {
    Staged,
    Unstaged,
}

/// An edit on the one path a move under the checkout changed. After a
/// refresh each returns that path to what the moved-from tip held, which is
/// exactly what a stale path holds, so only the evidence that the checkout
/// already took the move tells it from drift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MovedShape {
    /// The file deleted: after a refresh, the file the move added.
    Deleted,
    /// The file given an earlier commit's content: after a refresh, the
    /// moved-from tip's.
    Reverted,
    /// A commit's change undone: after a refresh, the move's, by `git revert
    /// --no-commit` ended with `--quit` (staged) or a reversed patch (unstaged).
    Revert,
    /// Another tracked file copied over it: after a refresh, one holding the
    /// moved-from tip's content.
    Copied,
    /// Its mode changed: after a refresh, back to the moved-from tip's.
    #[cfg(unix)]
    ModeChanged,
}

#[cfg(unix)]
fn set_exec(path: &Path, exec: bool) {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(path).unwrap().permissions();
    let mode = if exec {
        perms.mode() | 0o111
    } else {
        perms.mode() & !0o111
    };
    perms.set_mode(mode);
    std::fs::set_permissions(path, perms).unwrap();
}

/// Applies the reverse of `commit`'s change to `repo`, to the index as well
/// when `staging` says so.
fn apply_reversed(repo: &Path, scratch: &Path, commit: &str, staging: Staging) {
    std::fs::create_dir_all(scratch).unwrap();
    let patch = scratch.join("reverse.patch");
    let diff = common::git()
        .args(["show", "--format=", "--binary", commit])
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(diff.status.success());
    std::fs::write(&patch, &diff.stdout).unwrap();
    let patch = patch.to_str().unwrap();
    match staging {
        Staging::Staged => common::git_in(repo, &["apply", "-R", "--index", patch]),
        Staging::Unstaged => common::git_in(repo, &["apply", "-R", patch]),
    };
}

impl MovedShape {
    /// The move made from elsewhere, and the path it changes.
    fn make_move(self, phase: Phase, elsewhere: &Path) -> &'static str {
        match (self, phase) {
            (MovedShape::Deleted, Phase::Refreshed) => {
                std::fs::write(elsewhere.join("new.txt"), "new\n").unwrap();
                "new.txt"
            }
            #[cfg(unix)]
            (MovedShape::ModeChanged, Phase::Refreshed) => {
                set_exec(&elsewhere.join("notes.txt"), true);
                "notes.txt"
            }
            _ => {
                std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
                "notes.txt"
            }
        }
    }

    /// Makes the edit in `repo`, returning every path it touches.
    fn apply(
        self,
        phase: Phase,
        staging: Staging,
        repo: &Path,
        scratch: &Path,
    ) -> Vec<&'static str> {
        let stage = |path: &str| {
            if staging == Staging::Staged {
                common::git_in(repo, &["add", "-A", "--", path]);
            }
        };
        let touched = match (self, phase) {
            (MovedShape::Deleted, phase) => {
                let path = match phase {
                    Phase::Refreshed => "new.txt",
                    Phase::Drifted => "notes.txt",
                };
                std::fs::remove_file(repo.join(path)).unwrap();
                stage(path);
                vec![path]
            }
            (MovedShape::Reverted, phase) => {
                let content = match phase {
                    Phase::Refreshed => "two\n",
                    Phase::Drifted => "one\n",
                };
                std::fs::write(repo.join("notes.txt"), content).unwrap();
                stage("notes.txt");
                vec!["notes.txt"]
            }
            (MovedShape::Revert, Phase::Refreshed) => {
                match staging {
                    Staging::Staged => {
                        common::git_in(repo, &["revert", "--no-commit", "HEAD"]);
                        common::git_in(repo, &["revert", "--quit"]);
                    }
                    Staging::Unstaged => apply_reversed(repo, scratch, "HEAD", staging),
                }
                vec!["notes.txt"]
            }
            (MovedShape::Revert, Phase::Drifted) => {
                let root = common::git_in(repo, &["rev-list", "--max-parents=0", "HEAD"]);
                apply_reversed(repo, scratch, &root, staging);
                vec!["README.md"]
            }
            (MovedShape::Copied, phase) => {
                let from = match phase {
                    Phase::Refreshed => "spare.txt",
                    Phase::Drifted => "README.md",
                };
                std::fs::copy(repo.join(from), repo.join("notes.txt")).unwrap();
                stage("notes.txt");
                vec!["notes.txt"]
            }
            #[cfg(unix)]
            (MovedShape::ModeChanged, phase) => {
                set_exec(&repo.join("notes.txt"), phase == Phase::Drifted);
                stage("notes.txt");
                vec!["notes.txt"]
            }
        };
        if staging == Staging::Staged {
            assert!(
                !common::git_in(repo, &["diff", "--cached", "--name-only"]).is_empty(),
                "{self:?} staged nothing in {}",
                repo.display()
            );
        }
        assert!(
            common::git()
                .args(["rev-parse", "-q", "--verify", "REVERT_HEAD"])
                .current_dir(repo)
                .output()
                .unwrap()
                .stdout
                .is_empty(),
            "{self:?} must not leave an operation in progress, or the mid-operation guard \
             answers before the moved-from tip is read"
        );
        touched
    }
}

/// What a path holds in a checkout: its index entry, its file's bytes and,
/// on unix, the file's exec bits.
fn path_state(repo: &Path, paths: &[&str]) -> String {
    let mut out = String::new();
    for path in paths {
        out.push_str(&common::git_in(repo, &["ls-files", "-s", "--", path]));
        out.push_str(&format!(
            "\n{path}: {:?}",
            std::fs::read(repo.join(path)).ok()
        ));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(repo.join(path)).map(|m| m.permissions().mode() & 0o111);
            out.push_str(&format!(" exec {:?}", mode.ok()));
        }
        out.push('\n');
    }
    out
}

/// The paths listed beneath the first line holding `state`.
fn listing_under(stderr: &str, state: &str) -> Vec<String> {
    stderr
        .lines()
        .skip_while(|l| !l.contains(state))
        .skip(1)
        .take_while(|l| l.starts_with("    "))
        .map(|l| l.trim().to_owned())
        .collect()
}

/// The paths an `edits dirty` refusal lists.
fn edits_listing(stderr: &str) -> Vec<String> {
    stderr
        .lines()
        .skip_while(|l| !l.ends_with("edits dirty"))
        .skip(1)
        .take_while(|l| l.starts_with("    "))
        .map(|l| l.trim().to_owned())
        .collect()
}

/// `checkout`'s branch moves under it from elsewhere; with `Phase::Refreshed`
/// a landing refused on an unrelated edit then refreshes it. The edit made
/// next is refused as `edits dirty` and left exactly as it stands.
fn moved_edit_is_kept(shape: MovedShape, staging: Staging, phase: Phase, side: Side) {
    let f = fixture();
    let (checkout, branch) = match side {
        Side::Source => (f.ww_lib.clone(), "ww/project"),
        Side::Target => (f.primary_lib.clone(), "main"),
    };
    let mut moved_path = "";
    let moved = f.move_with(branch, |elsewhere| {
        moved_path = shape.make_move(phase, elsewhere)
    });
    if side == Side::Target {
        f.pin_primary(&moved);
    }
    assert!(
        common::git_in(&checkout, &["diff", "--cached", "--name-only"])
            .lines()
            .any(|l| l == moved_path),
        "the move left {moved_path} stale, so the checkout really drifted"
    );
    if phase == Phase::Refreshed {
        std::fs::write(checkout.join("README.md"), "edited\n").unwrap();
        let out = common::cli::run(&["land"], &f.ww);
        let stderr = common::cli::refused(&out, State::EditsDirty);
        assert!(
            stderr.contains("refreshed drift") && stderr.contains(moved_path),
            "the first landing refreshes the drift:\n{stderr}"
        );
        std::fs::write(checkout.join("README.md"), "init\n").unwrap();
        assert_eq!(
            common::git_in(&checkout, &["status", "--porcelain"]),
            "",
            "after the refresh the checkout stands at its HEAD"
        );
    }
    let touched = shape.apply(phase, staging, &checkout, &f.scratch);
    let before = path_state(&checkout, &touched);
    let primary_head = common::git_in(&f.primary_lib, &["rev-parse", "HEAD"]);

    let out = common::cli::run(&["land"], &f.ww);

    let held = phase == Phase::Drifted && shape != MovedShape::Revert;
    let stderr = common::cli::refused(
        &out,
        match held {
            true => State::EditsMovedAndEdited,
            false => State::EditsDirty,
        },
    );
    let listing = match held {
        true => listing_under(&stderr, "edits moved and edited"),
        false => edits_listing(&stderr),
    };
    for path in &touched {
        assert!(
            listing.iter().any(|l| l == path),
            "{shape:?} {staging:?} {phase:?} {side:?}: {path} is listed as an edit: \
             {listing:?}\n{stderr}"
        );
    }
    assert_eq!(
        path_state(&checkout, &touched),
        before,
        "{shape:?} {staging:?} {phase:?} {side:?}: the refused landing replaced the edit:\n{stderr}"
    );
    assert_eq!(
        common::git_in(&f.primary_lib, &["rev-parse", "HEAD"]),
        primary_head
    );
}

macro_rules! moved_edits {
    ($($name:ident: $shape:expr, $staging:expr, $phase:expr, $side:expr;)*) => {$(
        #[test]
        fn $name() {
            moved_edit_is_kept($shape, $staging, $phase, $side);
        }
    )*};
}

moved_edits! {
    moved_deletion_staged_drifted_source: MovedShape::Deleted, Staging::Staged, Phase::Drifted, Side::Source;
    moved_deletion_staged_drifted_target: MovedShape::Deleted, Staging::Staged, Phase::Drifted, Side::Target;
    moved_deletion_staged_refreshed_source: MovedShape::Deleted, Staging::Staged, Phase::Refreshed, Side::Source;
    moved_deletion_staged_refreshed_target: MovedShape::Deleted, Staging::Staged, Phase::Refreshed, Side::Target;
    moved_deletion_unstaged_drifted_source: MovedShape::Deleted, Staging::Unstaged, Phase::Drifted, Side::Source;
    moved_deletion_unstaged_drifted_target: MovedShape::Deleted, Staging::Unstaged, Phase::Drifted, Side::Target;
    moved_deletion_unstaged_refreshed_source: MovedShape::Deleted, Staging::Unstaged, Phase::Refreshed, Side::Source;
    moved_deletion_unstaged_refreshed_target: MovedShape::Deleted, Staging::Unstaged, Phase::Refreshed, Side::Target;
    moved_earlier_version_staged_drifted_source: MovedShape::Reverted, Staging::Staged, Phase::Drifted, Side::Source;
    moved_earlier_version_staged_drifted_target: MovedShape::Reverted, Staging::Staged, Phase::Drifted, Side::Target;
    moved_earlier_version_staged_refreshed_source: MovedShape::Reverted, Staging::Staged, Phase::Refreshed, Side::Source;
    moved_earlier_version_staged_refreshed_target: MovedShape::Reverted, Staging::Staged, Phase::Refreshed, Side::Target;
    moved_earlier_version_unstaged_drifted_source: MovedShape::Reverted, Staging::Unstaged, Phase::Drifted, Side::Source;
    moved_earlier_version_unstaged_drifted_target: MovedShape::Reverted, Staging::Unstaged, Phase::Drifted, Side::Target;
    moved_earlier_version_unstaged_refreshed_source: MovedShape::Reverted, Staging::Unstaged, Phase::Refreshed, Side::Source;
    moved_earlier_version_unstaged_refreshed_target: MovedShape::Reverted, Staging::Unstaged, Phase::Refreshed, Side::Target;
    moved_revert_staged_drifted_source: MovedShape::Revert, Staging::Staged, Phase::Drifted, Side::Source;
    moved_revert_staged_drifted_target: MovedShape::Revert, Staging::Staged, Phase::Drifted, Side::Target;
    moved_revert_staged_refreshed_source: MovedShape::Revert, Staging::Staged, Phase::Refreshed, Side::Source;
    moved_revert_staged_refreshed_target: MovedShape::Revert, Staging::Staged, Phase::Refreshed, Side::Target;
    moved_revert_unstaged_drifted_source: MovedShape::Revert, Staging::Unstaged, Phase::Drifted, Side::Source;
    moved_revert_unstaged_drifted_target: MovedShape::Revert, Staging::Unstaged, Phase::Drifted, Side::Target;
    moved_revert_unstaged_refreshed_source: MovedShape::Revert, Staging::Unstaged, Phase::Refreshed, Side::Source;
    moved_revert_unstaged_refreshed_target: MovedShape::Revert, Staging::Unstaged, Phase::Refreshed, Side::Target;
    moved_copy_staged_drifted_source: MovedShape::Copied, Staging::Staged, Phase::Drifted, Side::Source;
    moved_copy_staged_drifted_target: MovedShape::Copied, Staging::Staged, Phase::Drifted, Side::Target;
    moved_copy_staged_refreshed_source: MovedShape::Copied, Staging::Staged, Phase::Refreshed, Side::Source;
    moved_copy_staged_refreshed_target: MovedShape::Copied, Staging::Staged, Phase::Refreshed, Side::Target;
    moved_copy_unstaged_drifted_source: MovedShape::Copied, Staging::Unstaged, Phase::Drifted, Side::Source;
    moved_copy_unstaged_drifted_target: MovedShape::Copied, Staging::Unstaged, Phase::Drifted, Side::Target;
    moved_copy_unstaged_refreshed_source: MovedShape::Copied, Staging::Unstaged, Phase::Refreshed, Side::Source;
    moved_copy_unstaged_refreshed_target: MovedShape::Copied, Staging::Unstaged, Phase::Refreshed, Side::Target;
}

#[cfg(unix)]
moved_edits! {
    moved_mode_staged_drifted_source: MovedShape::ModeChanged, Staging::Staged, Phase::Drifted, Side::Source;
    moved_mode_staged_drifted_target: MovedShape::ModeChanged, Staging::Staged, Phase::Drifted, Side::Target;
    moved_mode_staged_refreshed_source: MovedShape::ModeChanged, Staging::Staged, Phase::Refreshed, Side::Source;
    moved_mode_staged_refreshed_target: MovedShape::ModeChanged, Staging::Staged, Phase::Refreshed, Side::Target;
    moved_mode_unstaged_drifted_source: MovedShape::ModeChanged, Staging::Unstaged, Phase::Drifted, Side::Source;
    moved_mode_unstaged_drifted_target: MovedShape::ModeChanged, Staging::Unstaged, Phase::Drifted, Side::Target;
    moved_mode_unstaged_refreshed_source: MovedShape::ModeChanged, Staging::Unstaged, Phase::Refreshed, Side::Source;
    moved_mode_unstaged_refreshed_target: MovedShape::ModeChanged, Staging::Unstaged, Phase::Refreshed, Side::Target;
}

// ---------------------------------------------------------------------------
// What a refresh never replaces, through `rwv land` and `rwv doctor --fix`
// ---------------------------------------------------------------------------

fn checkout_of(f: &Fixture, side: Side) -> (PathBuf, &'static str) {
    match side {
        Side::Source => (f.ww_lib.clone(), "ww/project"),
        Side::Target => (f.primary_lib.clone(), "main"),
    }
}

/// `rwv doctor --fix` in the workspace holding `side`'s checkout.
fn fix(f: &Fixture, side: Side) -> std::process::Output {
    let workspace = match side {
        Side::Source => &f.ww,
        Side::Target => &f.primary,
    };
    common::cli::run(&["doctor", "--fix"], workspace)
}

/// Moves `side`'s branch with `change` after `prepare` ran in its checkout,
/// then lands, refused as `state`, and runs `rwv doctor --fix`, each leaving
/// `kept` exactly as it stood.
fn landing_and_fix_keep(
    side: Side,
    state: State,
    compares: bool,
    kept: &[&str],
    prepare: impl FnOnce(&Path),
    change: impl FnOnce(&Path),
) {
    let f = fixture();
    let (checkout, branch) = checkout_of(&f, side);
    prepare(&checkout);
    let moved = f.move_with(branch, change);
    if side == Side::Target {
        f.pin_primary(&moved);
    }
    let before = path_state(&checkout, kept);

    let out = common::cli::run(&["land"], &f.ww);

    let stderr = common::cli::refused(&out, state);
    assert_eq!(
        path_state(&checkout, kept),
        before,
        "{side:?}: the landing replaced what was there:\n{stderr}"
    );
    let compare: Vec<String> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("git -C "))
        .map(str::to_owned)
        .collect();
    assert_eq!(
        compare.is_empty(),
        !compares,
        "the compare choice is printed where the VCS does not compare the file:\n{stderr}"
    );
    if state == State::EditsMovedAndEdited && !compares {
        assert!(
            stderr.contains("move out of the way"),
            "something in the way is offered the move-aside first:\n{stderr}"
        );
        assert!(!stderr.contains("set-aside-edited-drift"), "{stderr}");
    }

    let out = fix(&f, side);

    assert_eq!(
        path_state(&checkout, kept),
        before,
        "{side:?}: doctor --fix replaced what was there:\n{}",
        common::cli::describe(&out)
    );
    if !compares {
        return;
    }
    let workspace = match side {
        Side::Source => &f.ww,
        Side::Target => &f.primary,
    };
    for flag in ["--merge-edited-drift", "--set-aside-edited-drift"] {
        let out = common::cli::run(&["doctor", "--fix", flag, leaked(&checkout)], workspace);
        let stderr = common::cli::refused(&out, State::EditsMovedAndEdited);
        assert!(!stderr.contains("kept as restore point"), "{stderr}");
        assert!(stderr.contains("a restore point keeps it"), "{stderr}");
        assert_eq!(
            path_state(&checkout, kept),
            before,
            "{side:?}: {flag} replaced what was there:\n{stderr}"
        );
    }
    for line in &compare {
        let words: Vec<&str> = line.split_whitespace().collect();
        let ran = crate::common::cleared_env::command(words[0])
            .args(&words[1..])
            .output()
            .unwrap();
        assert!(
            ran.status.success(),
            "{line}: {}",
            common::cli::describe(&ran)
        );
    }
    let out = common::cli::run(&merge(&checkout), workspace);
    let said = common::cli::describe(&out);
    assert!(said.contains("kept as restore point"), "{said}");
    assert!(!said.contains("a restore point keeps it"), "{said}");
}

/// An untracked file stands where the move puts a directory: git would
/// remove the file to make the directory, and the file is in no commit. It
/// holds the checkout, offered the move-aside alone.
fn untracked_file_where_the_move_puts_a_directory(side: Side) {
    landing_and_fix_keep(
        side,
        State::EditsMovedAndEdited,
        false,
        &["docs"],
        |checkout| std::fs::write(checkout.join("docs"), "never committed\n").unwrap(),
        |elsewhere| {
            std::fs::create_dir_all(elsewhere.join("docs")).unwrap();
            std::fs::write(elsewhere.join("docs/x.txt"), "x\n").unwrap();
        },
    );
}

#[test]
fn an_untracked_file_where_the_move_puts_a_directory_is_kept_in_the_source() {
    untracked_file_where_the_move_puts_a_directory(Side::Source);
}

#[test]
fn an_untracked_file_where_the_move_puts_a_directory_is_kept_in_the_target() {
    untracked_file_where_the_move_puts_a_directory(Side::Target);
}

fn names(said: &str, path: &str) -> bool {
    said.split(|c: char| c.is_whitespace() || ",:;`()".contains(c))
        .any(|word| word == path)
}

/// Every verb the operator is sent to names what stands in the way and says to
/// move it, none claims to have mended the checkout, and moving it is enough.
#[test]
fn what_stands_in_the_way_in_the_target_is_named_by_each_verb_until_it_is_moved() {
    let f = fixture();
    std::fs::write(f.primary_lib.join("docs"), "never committed\n").unwrap();
    let moved = f.move_with("main", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::create_dir_all(elsewhere.join("docs")).unwrap();
        std::fs::write(elsewhere.join("docs/x.txt"), "x\n").unwrap();
    });
    f.pin_primary(&moved);
    let before = snapshot(&f.primary_lib);
    let lib = leaked(&f.primary_lib);
    // The git engine names the path the move writes, not the file that stands there.
    let in_the_way = match cfg!(feature = "jj-engine") {
        true => "docs",
        false => "docs/x.txt",
    };

    for (args, dir) in [
        (&["land"][..], &f.ww),
        (&["status"], &f.primary),
        (&["doctor"], &f.primary),
        (&["doctor", "--fix"], &f.primary),
        (
            &["doctor", "--fix", "--merge-edited-drift", lib],
            &f.primary,
        ),
        (
            &["doctor", "--fix", "--set-aside-edited-drift", lib],
            &f.primary,
        ),
        (&["lock"], &f.primary),
    ] {
        let out = common::cli::run(args, dir);
        let said = format!("rwv {args:?}: {}", common::cli::describe(&out));
        assert!(names(&said, in_the_way), "{said}");
        assert!(said.contains("out of the way"), "{said}");
        for untrue in [
            "[fixed] core: drift",
            "nothing to do",
            "nothing left to refresh",
            "brings them along",
            "target moved",
        ] {
            assert!(!said.contains(untrue), "`{untrue}` in {said}");
        }
        assert_eq!(snapshot(&f.primary_lib), before, "{said}");
        let kept = read(&f.primary_lib.join("docs"));
        assert_eq!(kept.as_deref(), Some("never committed\n"), "{said}");
    }

    let refused = common::cli::run(&["land"], &f.ww);
    let printed = String::from_utf8_lossy(&refused.stderr).into_owned();
    std::fs::rename(f.primary_lib.join("docs"), f.scratch.join("docs")).unwrap();
    let out = run_printed(&printed, "merge-edited-drift", &f.ww);
    let said = common::cli::describe(&out);
    let status = common::git_in(&f.primary_lib, &["status", "--porcelain"]);
    assert_eq!(status, "", "{said}");
    assert!(said.contains("refreshed drift"), "{said}");
    common::cli::succeed(&["land"], &f.ww);

    let landed = read(&f.primary_lib.join("docs/x.txt"));
    assert_eq!(landed.as_deref(), Some("x\n"));
}

/// A file put in the way once `doctor --fix` has read the checkout: nothing is
/// refreshed, so nothing is called fixed.
#[test]
fn doctor_fix_calls_nothing_fixed_where_a_file_got_in_the_way_as_it_ran() {
    let f = fixture();
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::create_dir_all(elsewhere.join("docs")).unwrap();
        std::fs::write(elsewhere.join("docs/x.txt"), "x\n").unwrap();
    });
    let held = held_at(&f, &f.ww, &["doctor", "--fix"], "drift-read");
    std::fs::write(f.ww_lib.join("docs"), "never committed\n").unwrap();

    let out = held.release();

    let said = common::cli::describe(&out);
    assert!(names(&said, "docs") || names(&said, "docs/x.txt"), "{said}");
    assert!(!said.contains("[fixed] core: drift"), "{said}");
    assert!(!said.contains("nothing left to refresh"), "{said}");
    let stands = |file: &str| read(&f.ww_lib.join(file));
    assert_eq!(stands("notes.txt").as_deref(), Some("two\n"), "{said}");
    assert_eq!(stands("docs").as_deref(), Some("never committed\n"));
    let note = f.primary_lib.join(".git/rwv-store-writing");
    assert!(!note.exists(), "a refused write is left to finish: {said}");

    let named = common::cli::run(&["doctor", "--fix"], &f.ww);
    let printed = String::from_utf8_lossy(&named.stderr).into_owned();
    std::fs::rename(f.ww_lib.join("docs"), f.scratch.join("docs")).unwrap();
    let out = run_printed(&printed, "merge-edited-drift", &f.ww);
    let said = common::cli::describe(&out);
    let status = common::git_in(&f.ww_lib, &["status", "--porcelain"]);
    assert_eq!(status, "", "{said}");
    assert!(said.contains("refreshed drift"), "{said}");
}

/// An ignored file stands where the move adds a file: git's merge treats an
/// ignored file as expendable, so only reading it first keeps it. It holds
/// the checkout as a file both moved and edited, offered moving it out of
/// the way.
fn ignored_file_where_the_move_adds_one(side: Side) {
    landing_and_fix_keep(
        side,
        State::EditsMovedAndEdited,
        false,
        &["build.log"],
        |checkout| {
            let exclude = common::git_in(
                checkout,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            );
            let exclude = Path::new(&exclude).join("info");
            std::fs::create_dir_all(&exclude).unwrap();
            std::fs::write(exclude.join("exclude"), "build.log\n").unwrap();
            std::fs::write(checkout.join("build.log"), "never committed\n").unwrap();
        },
        |elsewhere| {
            std::fs::write(elsewhere.join("build.log"), "committed\n").unwrap();
            common::git_in(elsewhere, &["add", "-f", "build.log"]);
        },
    );
}

#[test]
fn an_ignored_file_where_the_move_adds_one_is_kept_in_the_source() {
    ignored_file_where_the_move_adds_one(Side::Source);
}

#[test]
fn an_ignored_file_where_the_move_adds_one_is_kept_in_the_target() {
    ignored_file_where_the_move_adds_one(Side::Target);
}

/// A file git does not compare with its index entry carries a change the
/// move's file would overwrite: skip-worktree, or assume-unchanged. It holds
/// the checkout as a file both moved and edited.
fn unwatched_change_under_a_move(side: Side, flag: &'static str) {
    landing_and_fix_keep(
        side,
        State::EditsMovedAndEdited,
        true,
        &["notes.txt"],
        |checkout| {
            common::git_in(checkout, &["update-index", flag, "notes.txt"]);
            std::fs::write(checkout.join("notes.txt"), "local tweak\n").unwrap();
        },
        |elsewhere| std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap(),
    );
}

#[test]
fn a_skip_worktree_change_is_kept_in_the_source() {
    unwatched_change_under_a_move(Side::Source, "--skip-worktree");
}

#[test]
fn a_skip_worktree_change_is_kept_in_the_target() {
    unwatched_change_under_a_move(Side::Target, "--skip-worktree");
}

#[test]
fn an_assume_unchanged_change_is_kept_in_the_source() {
    unwatched_change_under_a_move(Side::Source, "--assume-unchanged");
}

#[test]
fn an_assume_unchanged_change_is_kept_in_the_target() {
    unwatched_change_under_a_move(Side::Target, "--assume-unchanged");
}

/// After `rwv doctor --fix` refreshed a move that added a file, the file's
/// staged deletion is the person's: neither the next fix nor a landing
/// restores it.
fn staged_deletion_after_a_fix(side: Side) {
    let f = fixture();
    let (checkout, branch) = checkout_of(&f, side);
    let moved = f.move_with(branch, |elsewhere| {
        std::fs::write(elsewhere.join("new.txt"), "new\n").unwrap()
    });
    if side == Side::Target {
        f.pin_primary(&moved);
    }
    let out = fix(&f, side);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        stdout.contains("refreshed drift") && stdout.contains("new.txt"),
        "{side:?}: the first fix refreshes the drift:\n{}",
        common::cli::describe(&out)
    );
    common::git_in(&checkout, &["rm", "-q", "new.txt"]);
    let before = path_state(&checkout, &["new.txt"]);

    let out = fix(&f, side);

    assert!(
        !String::from_utf8_lossy(&out.stdout).contains("refreshed drift"),
        "{}",
        common::cli::describe(&out)
    );
    assert_eq!(path_state(&checkout, &["new.txt"]), before);

    let out = common::cli::run(&["land"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsDirty);
    assert!(
        edits_listing(&stderr).iter().any(|l| l == "new.txt"),
        "{stderr}"
    );
    assert_eq!(path_state(&checkout, &["new.txt"]), before, "{stderr}");
}

#[test]
fn a_staged_deletion_after_a_fix_is_kept_in_the_source() {
    staged_deletion_after_a_fix(Side::Source);
}

#[test]
fn a_staged_deletion_after_a_fix_is_kept_in_the_target() {
    staged_deletion_after_a_fix(Side::Target);
}

/// A checkout refreshed by hand, which leaves no record of where it stands,
/// then given a staged deletion of a file the move added: the other path the
/// move changed already holds HEAD's entry, so the move was taken in a way
/// the checkout's history does not show, and the deletion leaves the path as
/// the old tip held it, which no reading tells from drift. It is kept as it
/// stands, held with the stash alone and no commit.
#[test]
fn a_staged_deletion_after_a_hand_refresh_is_kept_and_held() {
    let f = fixture();
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::write(elsewhere.join("new.txt"), "new\n").unwrap();
    });
    common::git_in(&f.ww_lib, &["checkout", "HEAD", "--", "."]);
    assert_eq!(common::git_in(&f.ww_lib, &["status", "--porcelain"]), "");
    common::git_in(&f.ww_lib, &["rm", "-q", "new.txt"]);
    let before = path_state(&f.ww_lib, &["new.txt"]);

    let out = common::cli::run(&["land"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsDriftLeftInPlace);
    assert!(stderr.contains("new.txt"), "{stderr}");
    assert!(!stderr.contains(" commit\n"), "{stderr}");
    assert!(!stderr.contains("refreshed"), "{stderr}");
    assert_eq!(path_state(&f.ww_lib, &["new.txt"]), before, "{stderr}");
}

/// A file already holding HEAD's content beside its old-tip index entry has
/// only the entry reset, and the landing proceeds.
#[test]
fn a_file_already_holding_heads_content_has_its_index_entry_reset() {
    let f = fixture();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    std::fs::write(f.ww_lib.join("notes.txt"), "three\n").unwrap();

    let out = common::cli::succeed(&["land"], &f.ww);

    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        stderr.contains("these paths held") && stderr.contains("notes.txt"),
        "{stderr}"
    );
    assert_eq!(common::git_in(&f.ww_lib, &["status", "--porcelain"]), "");
}

/// A checkout stopped in a revert, whose branch then moved under it: the
/// landing refuses the operation and refreshes nothing, the drifted path
/// included.
fn stopped_in_a_revert_under_a_move(side: Side) {
    let f = fixture();
    let (checkout, branch) = checkout_of(&f, side);
    let spare = common::git_in(&checkout, &["log", "-n1", "--format=%H", "--", "spare.txt"]);
    common::git_in(&checkout, &["revert", "--no-commit", &spare]);
    let moved = f.move_from_elsewhere(branch, "notes.txt", "three\n");
    if side == Side::Target {
        f.pin_primary(&moved);
    }
    let kept = ["notes.txt", "spare.txt"];
    let before = path_state(&checkout, &kept);

    let out = common::cli::run(&["land"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsMidOperation);
    assert!(!stderr.contains("refreshed"), "{stderr}");
    assert_eq!(path_state(&checkout, &kept), before, "{stderr}");
    assert!(
        !common::git_in(&checkout, &["rev-parse", "-q", "--verify", "REVERT_HEAD"]).is_empty(),
        "the revert is still in progress"
    );
}

#[test]
fn drift_in_a_source_stopped_in_a_revert_is_left() {
    stopped_in_a_revert_under_a_move(Side::Source);
}

#[test]
fn drift_in_a_target_stopped_in_a_revert_is_left() {
    stopped_in_a_revert_under_a_move(Side::Target);
}

// ---------------------------------------------------------------------------
// A refresh that cannot write: what the landing prints, and the route back
// ---------------------------------------------------------------------------

/// `rwv land` in the workweave, held at `point` once it has read the drift a
/// second time and is about to write it.
fn held_landing(f: &Fixture, point: &str) -> common::pause::Paused {
    let mut land = common::rwv_std();
    land.args(["land"]).current_dir(&f.ww);
    common::pause::Paused::spawn(land, point, &f.scratch.join(format!("pause-{point}")))
        .unwrap_or_else(|e| panic!("the landing reaches {point}: {e}"))
}

/// The workweave with the landing killed in it aborted, so the verbs that
/// refuse while a landing is recorded run.
#[cfg(not(feature = "jj-engine"))]
fn without_the_killed_landing(f: &Fixture) {
    let out = common::cli::run(&["abort"], &f.ww);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(!f.ww.join(".rwv-op").exists(), "the record stands");
}

/// The lines the `choices:` block prints.
fn choice_lines(stderr: &str) -> Vec<String> {
    stderr
        .lines()
        .skip_while(|l| *l != "choices:")
        .skip(1)
        .take_while(|l| l.starts_with(' '))
        .map(|l| l.trim().to_owned())
        .collect()
}

/// The landing refused with the drift left in place: the state's line, the
/// one route that reads the checkout again, and no choice that commits.
fn left_in_place(out: &std::process::Output, why: &str) -> String {
    let stderr = common::cli::refused(out, State::EditsDriftLeftInPlace);
    assert!(
        stderr.contains(why),
        "the reason is named, `{why}`:\n{stderr}"
    );
    let choices = choice_lines(&stderr);
    assert!(
        choices.iter().any(|l| l == "rwv land"),
        "the route is to land again: {choices:?}\n{stderr}"
    );
    assert!(
        !choices
            .iter()
            .any(|l| l.contains("commit") || l.contains("stash")),
        "nothing offers to commit or stash the old tip's content: {choices:?}\n{stderr}"
    );
    stderr
}

#[cfg(not(feature = "jj-engine"))]
fn source_head(f: &Fixture) -> String {
    common::git_in(&f.primary_lib, &["rev-parse", "HEAD"])
}

/// A file saved while the refresh is about to write is git's to refuse over:
/// nothing is written, the landing names the drift left in place and offers
/// to land again, and landing again finds the file both moved and edited,
/// which holds the whole checkout.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn an_edit_saved_as_the_refresh_starts_is_kept_and_landing_again_holds_the_checkout() {
    let f = fixture();
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::write(elsewhere.join("new.txt"), "new\n").unwrap();
    });
    let target = source_head(&f);
    let held = held_landing(&f, "bringup-marked");
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();

    let out = held.release();

    let stderr = left_in_place(&out, "a path changed after it was read");
    assert!(!stderr.contains("refreshed drift"), "{stderr}");
    assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("mine\n"));
    assert_eq!(read(&f.ww_lib.join("new.txt")), None, "{stderr}");
    assert_eq!(source_head(&f), target, "a refused landing moves nothing");

    let out = common::cli::run(&["land"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsMovedAndEdited);
    assert_eq!(
        listing_under(&stderr, "edits moved and edited"),
        vec!["notes.txt".to_owned()],
        "{stderr}"
    );
    assert!(!stderr.contains("refreshed drift"), "{stderr}");
    assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("mine\n"));
    assert_eq!(read(&f.ww_lib.join("new.txt")), None, "{stderr}");
}

/// The checkout takes part of the move by hand after the landing first read
/// it: read again before the write, it no longer shows the move under it, and
/// nothing is written, the path the move added included.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_hand_refresh_after_the_first_reading_voids_the_drift_before_the_write() {
    let f = fixture();
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::write(elsewhere.join("new.txt"), "new\n").unwrap();
    });
    let held = held_landing(&f, "drift-read");
    common::git_in(&f.ww_lib, &["checkout", "HEAD", "--", "notes.txt"]);

    let out = held.release();

    let stderr = left_in_place(&out, "a path changed after it was read");
    assert!(!stderr.contains("refreshed drift"), "{stderr}");
    assert_eq!(read(&f.ww_lib.join("new.txt")), None, "{stderr}");
}

/// The checkout takes part of the move by hand after the landing first read
/// it: what was taken is the moved tip's content, so the landing brings the
/// rest and lands.
#[cfg(feature = "jj-engine")]
#[test]
fn a_hand_refresh_after_the_first_reading_is_the_moves_content_and_the_rest_follows() {
    let f = fixture();
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::write(elsewhere.join("new.txt"), "new\n").unwrap();
    });
    let held = held_landing(&f, "drift-read");
    common::git_in(&f.ww_lib, &["checkout", "HEAD", "--", "notes.txt"]);

    let out = held.release();

    let said = common::cli::describe(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("refreshed drift"), "{said}");
    assert_eq!(
        read(&f.ww_lib.join("notes.txt")).as_deref(),
        Some("three\n")
    );
    assert_eq!(read(&f.ww_lib.join("new.txt")).as_deref(), Some("new\n"));
    assert_eq!(common::git_in(&f.ww_lib, &["status", "--porcelain"]), "");
}

/// Where a refresh has read the checkout, has said what it is about to write and
/// has written nothing yet.
const REFRESH_STARTS: &str = match cfg!(feature = "jj-engine") {
    true => "store-noted",
    false => "bringup-marked",
};

/// Moves `ww/project` adding `path` as a tracked file and runs `prepare` in
/// the source checkout; then lands, `put` putting something at the path while
/// the landing is about to write. That something is kept, and the drift left.
fn put_where_the_move_adds_a_file_as_the_refresh_starts(
    path: &str,
    then: State,
    prepare: impl FnOnce(&Path),
    put: impl FnOnce(&Path),
) {
    let f = fixture();
    prepare(&f.ww_lib);
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join(path), "committed\n").unwrap();
        common::git_in(elsewhere, &["add", "-f", path]);
    });
    let held = held_landing(&f, REFRESH_STARTS);
    put(&f.ww_lib);
    let before = path_state(&f.ww_lib, &[path]);

    let out = held.release();

    #[cfg(not(feature = "jj-engine"))]
    let stderr = left_in_place(&out, "a path changed after it was read");
    #[cfg(feature = "jj-engine")]
    let stderr = common::cli::refused(&out, then);
    assert!(!common::cli::prose(&stderr).contains("commit"), "{stderr}");
    assert_eq!(path_state(&f.ww_lib, &[path]), before, "{stderr}");

    let out = common::cli::run(&["land"], &f.ww);

    let stderr = common::cli::refused(&out, then);
    assert_eq!(path_state(&f.ww_lib, &[path]), before, "{stderr}");
}

#[test]
fn an_ignored_file_put_where_the_move_adds_one_as_the_refresh_starts_is_kept() {
    put_where_the_move_adds_a_file_as_the_refresh_starts(
        "build.log",
        State::EditsMovedAndEdited,
        |checkout| {
            let common_dir = common::git_in(
                checkout,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            );
            let info = Path::new(&common_dir).join("info");
            std::fs::create_dir_all(&info).unwrap();
            std::fs::write(info.join("exclude"), "build.log\n").unwrap();
        },
        |checkout| std::fs::write(checkout.join("build.log"), "never committed\n").unwrap(),
    );
}

#[test]
fn an_ignored_directory_put_where_the_move_adds_a_file_as_the_refresh_starts_is_kept() {
    put_where_the_move_adds_a_file_as_the_refresh_starts(
        "out",
        State::EditsMovedAndEdited,
        |checkout| {
            let common_dir = common::git_in(
                checkout,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            );
            let info = Path::new(&common_dir).join("info");
            std::fs::create_dir_all(&info).unwrap();
            std::fs::write(info.join("exclude"), "out/\n").unwrap();
        },
        |checkout| {
            std::fs::create_dir_all(checkout.join("out")).unwrap();
            std::fs::write(checkout.join("out/a.o"), "never committed\n").unwrap();
        },
    );
}

#[test]
fn an_untracked_file_put_where_the_move_adds_one_as_the_refresh_starts_is_kept() {
    put_where_the_move_adds_a_file_as_the_refresh_starts(
        "new.txt",
        State::EditsMovedAndEdited,
        |_| {},
        |checkout| std::fs::write(checkout.join("new.txt"), "never committed\n").unwrap(),
    );
}

/// A stale file deleted while the refresh is about to write stays deleted:
/// git's merge counts a missing file as up to date and would write it again.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_file_deleted_as_the_refresh_starts_stays_deleted() {
    let f = fixture();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    let held = held_landing(&f, "bringup-marked");
    std::fs::remove_file(f.ww_lib.join("notes.txt")).unwrap();

    let out = held.release();

    let stderr = left_in_place(&out, "a path changed after it was read");
    assert_eq!(read(&f.ww_lib.join("notes.txt")), None, "{stderr}");

    let out = common::cli::run(&["land"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsMovedAndEdited);
    assert!(
        listing_under(&stderr, "edits moved and edited")
            .iter()
            .any(|l| l == "notes.txt"),
        "{stderr}"
    );
    assert_eq!(read(&f.ww_lib.join("notes.txt")), None, "{stderr}");
}

/// Another process holding the index when the refresh writes: the landing
/// says the write failed, with git's account, and landing again once the
/// index is free refreshes and lands.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_write_that_fails_is_named_and_landing_again_refreshes() {
    let f = fixture();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    let lock = common::git_in(
        &f.ww_lib,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "index.lock",
        ],
    );
    let held = held_landing(&f, "bringup-marked");
    std::fs::write(&lock, "").unwrap();

    let out = held.release();

    let stderr = left_in_place(&out, "the write failed");
    assert!(
        stderr.contains("index.lock"),
        "git's own account is carried: {stderr}"
    );
    assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("two\n"));
    std::fs::remove_file(&lock).unwrap();

    let out = common::cli::succeed(&["land"], &f.ww);

    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(stderr.contains("refreshed drift"), "{stderr}");
    assert_eq!(
        read(&f.primary_lib.join("notes.txt")).as_deref(),
        Some("three\n")
    );
    assert_eq!(common::git_in(&f.ww_lib, &["status", "--porcelain"]), "");
}

/// The branch moved again while the refresh was about to write: nothing is
/// written or recorded, and landing again refreshes to the newer tip.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_second_move_as_the_refresh_starts_is_left_for_the_next_landing() {
    let f = fixture();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    let held = held_landing(&f, "bringup-marked");
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "four\n").unwrap();
        std::fs::write(elsewhere.join("README.md"), "moved again\n").unwrap();
    });

    let out = held.release();

    let stderr = left_in_place(&out, "the branch moved again");
    assert!(!stderr.contains("refreshed drift"), "{stderr}");
    assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("two\n"));

    let out = common::cli::succeed(&["land"], &f.ww);

    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(stderr.contains("refreshed drift"), "{stderr}");
    assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("four\n"));
    assert_eq!(
        read(&f.ww_lib.join("README.md")).as_deref(),
        Some("moved again\n")
    );
    assert_eq!(common::git_in(&f.ww_lib, &["status", "--porcelain"]), "");
}

/// Unresolved conflicts in the index: the drift is left, its route is to look
/// at them with the VCS's status and land again, and the checkout's other
/// edits are listed with no choice of their own. Resolving them as that
/// status says and landing again refreshes the drift and lands.
#[test]
fn unresolved_conflicts_leave_the_drift_and_resolving_them_then_landing_again_lands() {
    let f = fixture();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    let blob = common::git_in(&f.ww_lib, &["rev-parse", "HEAD:spare.txt"]);
    let zero = "0".repeat(blob.len());
    let info = format!(
        "0 {zero}\tspare.txt\n100644 {blob} 1\tspare.txt\n100644 {blob} 2\tspare.txt\n\
         100644 {blob} 3\tspare.txt\n"
    );
    let mut stage = common::git();
    stage
        .args(["update-index", "--index-info"])
        .current_dir(&f.ww_lib)
        .stdin(std::process::Stdio::piped());
    let mut child = stage.spawn().unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), info.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());

    let out = common::cli::run(&["land"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsDriftLeftInPlace);
    assert!(stderr.contains("unresolved conflicts"), "{stderr}");
    let status = format!(
        "git -C {} status",
        repoweave::path_spelling::command_word(&f.ww_lib)
    );
    let choices = choice_lines(&stderr);
    assert!(
        choices.contains(&status) && choices.iter().any(|l| l == "rwv land"),
        "{choices:?}\n{stderr}"
    );
    assert!(
        !choices
            .iter()
            .any(|l| l.contains("commit") || l.contains("stash")),
        "{choices:?}\n{stderr}"
    );
    assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("two\n"));

    let unmerged = common::git_in(&f.ww_lib, &["diff", "--name-only", "--diff-filter=U"]);
    assert_eq!(unmerged.lines().collect::<Vec<_>>(), ["spare.txt"]);
    common::git_in(&f.ww_lib, &["add", "spare.txt"]);
    let out = common::cli::succeed(&["land"], &f.ww);

    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        stderr.contains("refreshed drift") && stderr.contains("notes.txt"),
        "{stderr}"
    );
    assert_eq!(
        read(&f.primary_lib.join("notes.txt")).as_deref(),
        Some("three\n")
    );
}

/// The move changes two files, one of which already holds the new content:
/// that one takes its index entry alone. A file write declined leaves that
/// index entry as it was and records nothing, so the next landing still
/// reads it as drift and resets it.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_declined_file_write_leaves_the_index_entries_and_records_nothing() {
    let f = fixture();
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::write(elsewhere.join("spare.txt"), "spare moved\n").unwrap();
    });
    std::fs::write(f.ww_lib.join("spare.txt"), "spare moved\n").unwrap();
    let held = held_landing(&f, "bringup-marked");
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();

    let out = held.release();

    let stderr = left_in_place(&out, "a path changed after it was read");
    assert!(
        common::git_in(&f.ww_lib, &["diff", "--cached", "--name-only"])
            .lines()
            .any(|l| l == "spare.txt"),
        "the index entry is not reset alone:\n{stderr}"
    );

    let out = common::cli::run(&["land"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsMovedAndEdited);
    assert!(
        !stderr.contains("refreshed drift"),
        "a file both moved and edited holds the whole checkout:\n{stderr}"
    );
    assert_eq!(
        listing_under(&stderr, "edits moved and edited"),
        vec!["notes.txt".to_owned()],
        "{stderr}"
    );
}

/// A move of every shape: two files changed, one of them already holding
/// the new content here, a file and a file under a new directory added, a
/// file deleted, a file turned into a directory, a directory turned into a
/// file, and, where links exist, a link added.
fn move_of_every_shape(f: &Fixture) {
    std::fs::create_dir_all(f.ww_lib.join("dir")).unwrap();
    commit_file(&f.ww_lib, "dir/inner.txt", "inner\n", "dir");
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::write(elsewhere.join("spare.txt"), "spare moved\n").unwrap();
        std::fs::write(elsewhere.join("new.txt"), "new\n").unwrap();
        std::fs::create_dir_all(elsewhere.join("pkg")).unwrap();
        std::fs::write(elsewhere.join("pkg/mod.rs"), "mod\n").unwrap();
        std::fs::remove_file(elsewhere.join("README.md")).unwrap();
        std::fs::remove_file(elsewhere.join("feature.txt")).unwrap();
        std::fs::create_dir_all(elsewhere.join("feature.txt")).unwrap();
        std::fs::write(elsewhere.join("feature.txt/x"), "x\n").unwrap();
        std::fs::remove_dir_all(elsewhere.join("dir")).unwrap();
        std::fs::write(elsewhere.join("dir"), "dir as a file\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("notes.txt", elsewhere.join("link")).unwrap();
    });
    std::fs::write(f.ww_lib.join("spare.txt"), "spare moved\n").unwrap();
}

/// Every file [`move_of_every_shape`] writes holds the moved tip's content.
fn holds_every_shape(f: &Fixture) -> bool {
    let link = {
        #[cfg(unix)]
        {
            std::fs::read_link(f.ww_lib.join("link")).ok() == Some(PathBuf::from("notes.txt"))
        }
        #[cfg(not(unix))]
        {
            true
        }
    };
    read(&f.ww_lib.join("notes.txt")).as_deref() == Some("three\n")
        && read(&f.ww_lib.join("new.txt")).as_deref() == Some("new\n")
        && read(&f.ww_lib.join("pkg/mod.rs")).as_deref() == Some("mod\n")
        && !f.ww_lib.join("README.md").exists()
        && read(&f.ww_lib.join("feature.txt/x")).as_deref() == Some("x\n")
        && read(&f.ww_lib.join("dir")).as_deref() == Some("dir as a file\n")
        && link
}

/// The refresh writes its files before any index entry, and a landing
/// killed between the two leaves every index entry at the old tip beside
/// files holding HEAD's content, which still reads as drift whatever the
/// move did to each path: the next verb writes the entries.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_refresh_killed_between_its_writes_still_reads_as_drift() {
    let f = fixture();
    move_of_every_shape(&f);
    let held = held_landing(&f, "bringup-files");
    drop(held);
    assert!(holds_every_shape(&f), "the files were written first");
    assert_eq!(
        common::git_in(&f.ww_lib, &["ls-files", "--", "new.txt", "README.md"]),
        "README.md",
        "no index entry was written"
    );

    let out = common::cli::run(&["doctor", "--fix"], &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("refreshed drift"), "{said}");
    assert!(holds_every_shape(&f), "{said}");
    assert_eq!(
        common::git_in(&f.ww_lib, &["status", "--porcelain"]),
        "",
        "{said}"
    );
}

fn drift_scratch(repo: &Path) -> Vec<String> {
    let dir = common::git_in(repo, &["rev-parse", "--absolute-git-dir"]);
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("rwv-scratch-"))
        .collect()
}

/// A refresh killed while its copy of the index stands in the git dir: the
/// next refresh removes what it left and finishes the refresh.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_refresh_killed_with_its_index_copy_written_leaves_nothing_after_the_next() {
    let f = fixture();
    move_of_every_shape(&f);
    drop(held_landing(&f, "drift-write-spawn"));
    assert!(!drift_scratch(&f.ww_lib).is_empty());

    let out = common::cli::run(&["doctor", "--fix"], &f.ww);

    let said = common::cli::describe(&out);
    assert_eq!(drift_scratch(&f.ww_lib), Vec::<String>::new(), "{said}");
    assert_eq!(
        common::git_in(&f.ww_lib, &["status", "--porcelain"]),
        "",
        "{said}"
    );
}

/// Every kind of scratch file a verb makes in the git dir goes through one
/// owner: a verb killed holding one leaves only what the next verb's call
/// sweeps, and a verb still running keeps its own while another verb, kept
/// out of the checkout by the running one's hold, runs beside it.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_killed_verbs_scratch_is_swept_by_the_next_call_and_a_running_ones_is_left() {
    let f = fixture();
    let project = f.ww.join("projects").join(PROJECT);
    std::fs::create_dir_all(&f.scratch).unwrap();
    commit_file(&f.ww_lib, "extra.txt", "extra\n", "extra");
    let held_lock = |name: &str| {
        let mut lock = common::rwv_std();
        lock.args(["lock", "--commit"]).current_dir(&f.ww);
        common::pause::Paused::spawn(lock, "scratch-taken", &f.scratch.join(name))
            .expect("the verb reaches its scratch")
    };
    held_lock("killed").kill();
    let killed = drift_scratch(&project);
    assert!(!killed.is_empty(), "the kill leaves its owner file");

    let running = held_lock("running");
    let left = drift_scratch(&project);
    assert!(
        killed.iter().all(|name| !left.contains(name)),
        "{killed:?} {left:?}"
    );
    let seen = left;
    assert!(!seen.is_empty(), "the second verb holds its own owner file");
    let beside = common::cli::run(&["lock", "--commit"], &f.ww);
    assert!(
        !beside.status.success(),
        "{}",
        common::cli::describe(&beside)
    );
    let left = drift_scratch(&project);
    assert!(
        seen.iter().all(|name| left.contains(name)),
        "{seen:?} {left:?}"
    );
    drop(running);
}

/// Where the filesystem has no advisory locks the refresh still runs: the
/// lock only tells a sweep a file is not abandoned. The jj engine writes a store
/// only under its lock, and says what it left for want of one.
#[test]
fn a_refresh_runs_on_a_filesystem_with_no_file_locks() {
    let f = fixture();
    move_of_every_shape(&f);
    #[cfg(unix)]
    let before = files_of(&f.ww_lib);

    let out = common::rwv_std()
        .args(["doctor", "--fix"])
        .current_dir(&f.ww)
        .env("RWV_TEST_WITHHOLD", "advisory-lock")
        .output()
        .expect("rwv runs");

    let said = common::cli::describe(&out);
    if common::ENGINE == "jj" {
        assert!(said.contains("drift left in place"), "{said}");
        assert!(said.contains("no file locks"), "{said}");
        #[cfg(unix)]
        assert_eq!(files_of(&f.ww_lib), before, "{said}");
        return;
    }
    assert!(said.contains("refreshed drift"), "{said}");
    assert!(holds_every_shape(&f), "{said}");
    assert_eq!(drift_scratch(&f.ww_lib), Vec::<String>::new(), "{said}");
}

/// A second refresh while the first stands with its index copy written
/// leaves that copy alone: the first's write still runs through it.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_refresh_leaves_a_running_refreshs_index_copy_alone() {
    let f = fixture();
    move_of_every_shape(&f);
    let held = held_landing(&f, "drift-write-spawn");
    let running = drift_scratch(&f.ww_lib);
    assert!(!running.is_empty());

    let out = common::cli::run(&["lock"], &f.ww);

    let said = common::cli::describe(&out);
    let left = drift_scratch(&f.ww_lib);
    assert!(
        running.iter().all(|name| left.contains(name)),
        "{running:?} {left:?}\n{said}"
    );
    let out = held.release();
    let said = common::cli::describe(&out);
    assert!(holds_every_shape(&f), "{said}");
    assert_eq!(drift_scratch(&f.ww_lib), Vec::<String>::new(), "{said}");
}

/// Every file of the checkout, less what the engine keeps there.
#[cfg(unix)]
#[expect(
    clippy::disallowed_methods,
    reason = "every path here is a join onto `checkout`, so the prefix is lexical by construction"
)]
fn files_of(checkout: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut found = common::unchanged::everything(checkout);
    found.retain(|path, _| !path.starts_with(checkout.join(".jj")));
    found
}

/// A file write declined part way. git leaves the files it wrote before it, and
/// the jj engine none of them. Once what stopped it is cleared, the printed
/// choice finishes the refresh, nothing having been edited.
#[cfg(unix)]
#[test]
fn a_file_write_declined_part_way_is_finished_by_the_printed_choice() {
    let f = fixture();
    std::fs::create_dir_all(f.ww_lib.join("ro")).unwrap();
    commit_file(&f.ww_lib, "ro/x.txt", "x\n", "ro");
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("ro/x.txt"), "x2\n").unwrap();
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::write(elsewhere.join("new.txt"), "new\n").unwrap();
    });
    let before = files_of(&f.ww_lib);
    set_writable(&f.ww_lib.join("ro"), false);
    let out = common::cli::run(&["lock"], &f.ww);
    set_writable(&f.ww_lib.join("ro"), true);
    let said = common::cli::refused(&out, State::EditsDriftLeftInPlace);
    if common::ENGINE == "git" {
        assert_eq!(
            read(&f.ww_lib.join("new.txt")).as_deref(),
            Some("new\n"),
            "git wrote the added file before it stopped:\n{said}"
        );
    } else {
        assert_eq!(files_of(&f.ww_lib), before, "{said}");
    }

    let commands: Vec<String> = choice_lines(&said)
        .into_iter()
        .filter(|l| l.starts_with("rwv ") || l.starts_with("git "))
        .collect();
    assert_eq!(commands, vec!["rwv doctor --fix".to_owned()], "{said}");
    let words: Vec<&str> = commands[0].split_whitespace().collect();

    let out = common::cli::run(&words[1..], &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("[fixed] core: drift in"), "{said}");
    assert_eq!(
        common::git_in(&f.ww_lib, &["status", "--porcelain"]),
        "",
        "{said}"
    );
    assert_eq!(read(&f.ww_lib.join("ro/x.txt")).as_deref(), Some("x2\n"));
    let out = common::cli::run(&["lock"], &f.ww);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
}

/// Another process taking the index between the refresh's two writes: the
/// index write fails, the files the move adds stand written, and once the
/// index is free the next verb finishes the refresh. The jj engine holds the
/// index from before its first file, so none can.
#[test]
fn an_index_lock_taken_between_the_writes_reads_as_drift() {
    let f = fixture();
    move_of_every_shape(&f);
    let lock = common::git_in(
        &f.ww_lib,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "index.lock",
        ],
    );
    if common::ENGINE == "jj" {
        let mut land = common::rwv_std();
        land.args(["land"])
            .current_dir(&f.ww)
            .env("RWV_TEST_PAUSE_IN", &f.ww_lib);
        let pause = f.scratch.join("pause-store-files");
        let held = common::pause::Paused::spawn(land, "store-files", &pause)
            .unwrap_or_else(|e| panic!("{e}"));
        let taken = std::fs::File::options()
            .write(true)
            .create_new(true)
            .open(&lock);
        assert!(taken.is_err(), "the write holds the index");
        let said = common::cli::describe(&held.release());
        assert!(holds_every_shape(&f), "{said}");
        assert_eq!(
            common::git_in(&f.ww_lib, &["status", "--porcelain"]),
            "",
            "{said}"
        );
        return;
    }
    let held = held_landing(&f, "bringup-files");
    std::fs::write(&lock, "").unwrap();

    let out = held.release();

    let said = left_in_place(&out, "the write failed");
    assert!(
        said.contains("index.lock"),
        "git's own account is carried: {said}"
    );
    assert!(holds_every_shape(&f), "{said}");
    std::fs::remove_file(&lock).unwrap();

    let out = common::cli::run(&["lock"], &f.ww);

    let said = common::cli::describe(&out);
    assert!(out.status.success(), "{said}");
    assert_eq!(
        common::git_in(&f.ww_lib, &["status", "--porcelain"]),
        "",
        "{said}"
    );
}

/// The operator stages an edit of one moved file between the refresh's two
/// writes: that file alone is held as moved and edited; every path the move
/// added, deleted or swapped still reads as drift.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn an_edit_staged_between_the_writes_is_the_only_one_held() {
    let f = fixture();
    move_of_every_shape(&f);
    let held = held_landing(&f, "bringup-files");
    std::fs::write(f.ww_lib.join("notes.txt"), "operator staged this\n").unwrap();
    common::git_in(&f.ww_lib, &["add", "notes.txt"]);

    let out = held.release();
    common::cli::refused(&out, State::EditsDriftLeftInPlace);

    let out = common::cli::run(&["lock"], &f.ww);

    let said = common::cli::refused(&out, State::EditsMovedAndEdited);
    assert_eq!(
        listing_under(&said, "edits moved and edited"),
        vec!["notes.txt".to_owned()],
        "{said}"
    );
    assert_eq!(
        read(&f.ww_lib.join("notes.txt")).as_deref(),
        Some("operator staged this\n")
    );
}

/// A second verb run while the first stands between its two writes finds
/// the checkout held by a live rwv call and writes nothing there; the first
/// then finishes its own refresh.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_verb_run_between_another_refreshs_writes_leaves_the_checkout_to_it() {
    let f = fixture();
    move_of_every_shape(&f);
    let held = held_landing(&f, "bringup-files");
    let before = common::git_in(&f.ww_lib, &["status", "--porcelain"]);

    let out = common::cli::run(&["doctor", "--fix"], &f.ww);

    let said = common::cli::describe(&out);
    assert!(!said.contains("refreshed drift"), "{said}");
    assert_eq!(
        common::git_in(&f.ww_lib, &["status", "--porcelain"]),
        before,
        "{said}"
    );
    let out = held.release();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(common::git_in(&f.ww_lib, &["status", "--porcelain"]), "");
    assert!(holds_every_shape(&f));
}

/// An edit refused beside drift whose refresh was declined is listed with no
/// choice: committing there would commit the old tip's content with it.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn an_edit_beside_drift_left_in_place_is_offered_no_commit() {
    let f = fixture();
    std::fs::write(f.ww_lib.join("README.md"), "edited\n").unwrap();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    let held = held_landing(&f, "bringup-marked");
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();

    let out = held.release();

    let stderr = left_in_place(&out, "a path changed after it was read");
    common::cli::refused(&out, State::EditsDirty);
    assert!(
        edits_listing(&stderr).iter().any(|l| l == "README.md"),
        "{stderr}"
    );
}

// ---------------------------------------------------------------------------
// Checkouts the merge would treat otherwise than as a refresh
// ---------------------------------------------------------------------------

/// A worktree whose index file is gone: git's merge would read it as an
/// initial checkout and write every file, the ignored ones standing at paths
/// the move did not touch included (an untracked one makes it refuse
/// whole, so every file here is ignored). Nothing reads as moved under it.
#[test]
fn a_worktree_with_no_index_is_not_refreshed() {
    let f = fixture();
    f.move_from_elsewhere("ww/project", "new.txt", "new\n");
    let common_dir = common::git_in(
        &f.ww_lib,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    std::fs::create_dir_all(Path::new(&common_dir).join("info")).unwrap();
    std::fs::write(Path::new(&common_dir).join("info/exclude"), "*.md\n*.txt\n").unwrap();
    let index = common::git_in(
        &f.ww_lib,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    );
    std::fs::remove_file(&index).unwrap();
    std::fs::write(f.ww_lib.join("README.md"), "mine, ignored\n").unwrap();

    let out = common::cli::run(&["land"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsDirty);
    assert!(!stderr.contains("refreshed"), "{stderr}");
    assert_eq!(
        read(&f.ww_lib.join("README.md")).as_deref(),
        Some("mine, ignored\n")
    );
    assert_eq!(read(&f.ww_lib.join("new.txt")), None);

    let out = fix(&f, Side::Source);

    assert_eq!(
        read(&f.ww_lib.join("README.md")).as_deref(),
        Some("mine, ignored\n"),
        "{}",
        common::cli::describe(&out)
    );
}

/// A move that turns a file into a directory is refreshed whole: the file
/// the move removes does not stand in the way of the directory.
#[test]
fn a_move_turning_a_file_into_a_directory_is_refreshed_whole() {
    let f = fixture();
    f.move_with("ww/project", |elsewhere| {
        std::fs::remove_file(elsewhere.join("spare.txt")).unwrap();
        std::fs::create_dir_all(elsewhere.join("spare.txt")).unwrap();
        std::fs::write(elsewhere.join("spare.txt/inner.txt"), "inner\n").unwrap();
    });

    let out = common::cli::succeed(&["land"], &f.ww);

    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(stderr.contains("refreshed drift"), "{stderr}");
    assert_eq!(
        read(&f.ww_lib.join("spare.txt/inner.txt")).as_deref(),
        Some("inner\n")
    );
    assert_eq!(common::git_in(&f.ww_lib, &["status", "--porcelain"]), "");
}

/// A move that turns a directory into a file is refreshed whole: the files
/// the move removes from the directory do not stand in the way of the file.
#[test]
fn a_move_turning_a_directory_into_a_file_is_refreshed_whole() {
    let f = fixture();
    f.move_with("ww/project", |elsewhere| {
        std::fs::create_dir_all(elsewhere.join("docs")).unwrap();
        std::fs::write(elsewhere.join("docs/a.txt"), "a\n").unwrap();
    });
    let out = fix(&f, Side::Source);
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("refreshed drift"),
        "{}",
        common::cli::describe(&out)
    );
    f.move_with("ww/project", |elsewhere| {
        std::fs::remove_dir_all(elsewhere.join("docs")).unwrap();
        std::fs::write(elsewhere.join("docs"), "now a file\n").unwrap();
    });

    let out = common::cli::succeed(&["land"], &f.ww);

    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(stderr.contains("refreshed drift"), "{stderr}");
    assert_eq!(
        read(&f.ww_lib.join("docs")).as_deref(),
        Some("now a file\n")
    );
    assert_eq!(common::git_in(&f.ww_lib, &["status", "--porcelain"]), "");
}

/// `rwv doctor --fix` held as it is about to write, a file saved meanwhile:
/// the fix names the drift left in place and its route; running that route
/// finds the file both moved and edited and writes nothing to the checkout,
/// and the saved file is kept throughout.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn doctor_fix_names_a_declined_write_and_running_it_again_holds_the_checkout() {
    let f = fixture();
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::write(elsewhere.join("new.txt"), "new\n").unwrap();
    });
    let mut doctor = common::rwv_std();
    doctor.args(["doctor", "--fix"]).current_dir(&f.ww);
    let held = common::pause::Paused::spawn(doctor, "bringup-marked", &f.scratch.join("pause"))
        .unwrap_or_else(|e| panic!("the fix reaches its write: {e}"));
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();

    let out = held.release();

    let said = common::cli::describe(&out);
    assert!(
        said.contains("drift left in place") && said.contains("run `rwv doctor --fix`"),
        "{said}"
    );
    assert_eq!(read(&f.ww_lib.join("new.txt")), None, "{said}");

    let out = fix(&f, Side::Source);

    let said = common::cli::refused(&out, State::EditsMovedAndEdited);
    assert!(!said.contains("refreshed drift"), "{said}");
    assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("mine\n"));
    assert_eq!(read(&f.ww_lib.join("new.txt")), None, "{said}");
}

/// `rwv <args>` in `dir`, held at `point`.
fn held_at(f: &Fixture, dir: &Path, args: &[&str], point: &str) -> common::pause::Paused {
    let mut cmd = common::rwv_std();
    cmd.args(args).current_dir(dir);
    common::pause::Paused::spawn(cmd, point, &f.scratch.join(format!("pause-{point}")))
        .unwrap_or_else(|e| panic!("rwv {args:?} reaches {point}: {e}"))
}

/// Runs the printed choice line holding `holding`, as printed: a `git -C`
/// line through git, an `rwv` line through the binary under test.
fn run_printed(said: &str, holding: &str, dir: &Path) -> std::process::Output {
    let lines = || said.lines().map(str::trim);
    let line = lines()
        .find(|l| *l == holding)
        .or_else(|| {
            lines().find(|l| {
                (l.starts_with("git -C ") || l.starts_with("rwv ")) && l.contains(holding)
            })
        })
        .unwrap_or_else(|| panic!("no printed line holds `{holding}`:\n{said}"));
    let words: Vec<&str> = line.split_whitespace().collect();
    match words[0] {
        "rwv" => common::cli::run(&words[1..], dir),
        _ => crate::common::cleared_env::command(words[0])
            .args(&words[1..])
            .output()
            .unwrap(),
    }
}

fn leaked(text: &Path) -> &'static str {
    Box::leak(text.display().to_string().into_boxed_str())
}

fn take_files_as_edits(checkout: &Path) -> [&'static str; 4] {
    ["doctor", "--fix", "--take-files-as-edits", leaked(checkout)]
}

fn merge(checkout: &Path) -> [&'static str; 4] {
    ["doctor", "--fix", "--merge-edited-drift", leaked(checkout)]
}

/// The seat's `notes.txt` edited while the move changed it, carried with a
/// conflict, then walked away from: the checkout stands set back where its
/// files stood, the edit standing over that tip.
fn set_back_by_a_walk_away(f: &Fixture) {
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
    });
    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);
    let said = common::cli::describe(&out);
    let backup = carry_backup_named(&said);
    let marker = repoweave::path_spelling::printed_path(common::git_in(
        &f.ww_lib,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "rwv-marker",
        ],
    ));
    let out = common::cli::run(
        &["restore-point", "restore", LIB, &backup, "--whole"],
        &f.ww,
    );
    assert!(
        out.status.success(),
        "{}\nmarker: {:?}\nafter the carry:\n{said}",
        common::cli::describe(&out),
        std::fs::read_to_string(&marker)
    );
    assert_eq!(
        common::git_in(&f.ww_lib, &["status", "--porcelain"]),
        "M notes.txt",
        "set back, only the edit differs from HEAD"
    );
}

/// The seat's `lib` edits carried, then walked away from: set back.
fn walk_away_from_a_carry(f: &Fixture) {
    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);
    let backup = carry_backup_named(&common::cli::describe(&out));
    let out = common::cli::run(
        &["restore-point", "restore", LIB, &backup, "--whole"],
        &f.ww,
    );
    assert!(out.status.success(), "{}", common::cli::describe(&out));
}

/// The restore point a carry's report names, as `rwv restore-point list` names it.
fn carry_backup_named(said: &str) -> String {
    let at = said
        .find("kept as restore point ")
        .unwrap_or_else(|| panic!("no carry restore point named:\n{said}"));
    said[at + "kept as restore point ".len()..]
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned()
}

/// A carry walked away from: every verb names it `set back` with no commit,
/// and the printed merge carries it again, the edit kept.
#[test]
fn a_carry_walked_away_from_is_carried_again_by_the_flag() {
    let f = fixture();
    set_back_by_a_walk_away(&f);
    for verb in [&["land"][..], &["lock"], &["doctor", "--fix"]] {
        let out = common::cli::run(verb, &f.ww);
        let stderr = common::cli::refused(&out, State::EditsSetBack);
        assert!(
            !common::cli::prose(&stderr).contains("commit"),
            "{verb:?}:\n{stderr}"
        );
        assert!(
            stderr.contains("rwv doctor --fix --merge-edited-drift "),
            "{verb:?}:\n{stderr}"
        );
    }
    let out = common::cli::run(&["land"], &f.ww);
    let out = run_printed(
        &String::from_utf8_lossy(&out.stderr),
        "merge-edited-drift",
        &f.ww,
    );
    let said = common::cli::describe(&out);
    assert!(said.contains("notes.txt did not merge"), "{said}");
    let notes = read(&f.ww_lib.join("notes.txt")).unwrap();
    assert!(notes.contains("mine") && notes.contains("three"), "{notes}");
}

/// Work saved in a set-back checkout before the merge is run again is in
/// the restore point that run takes and in the result: nothing is put back over it.
#[test]
fn work_saved_after_a_walk_away_is_kept_by_the_next_run() {
    let f = fixture();
    set_back_by_a_walk_away(&f);
    std::fs::write(
        f.ww_lib.join("notes.txt"),
        "mine, and an hour of new work\n",
    )
    .unwrap();
    std::fs::write(f.ww_lib.join("README.md"), "new work beside it\n").unwrap();

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("kept as restore point"), "{said}");
    assert!(
        read(&f.ww_lib.join("notes.txt"))
            .unwrap()
            .contains("an hour of new work"),
        "{said}"
    );
    assert_eq!(
        read(&f.ww_lib.join("README.md")).as_deref(),
        Some("new work beside it\n"),
        "{said}"
    );
    let backup = backup_tip(&f, &carry_backup_named(&said));
    assert!(
        common::git_in(&f.ww_lib, &["show", &format!("{backup}:notes.txt")])
            .contains("an hour of new work"),
        "the restore point the run names holds the work: {backup}\n{said}"
    );
}

/// A carry walked away from, then the checkout moved on with git: the stop
/// its record holds no longer stands. `rwv doctor` names the record, only
/// `rwv doctor --fix` in the checkout's own workspace releases it, and what
/// the carry kept stays listed.
#[test]
fn a_stop_the_operator_moved_off_with_git_is_named_and_released_from_its_own_workspace() {
    let f = fixture();
    set_back_by_a_walk_away(&f);
    let record = repoweave::path_spelling::printed_path(common::git_in(
        &f.ww_lib,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "rwv-record",
        ],
    ));
    let backups = common::git_in(&f.ww_lib, &["for-each-ref", "refs/rwv/backup/"]);
    assert!(record.exists());
    common::git_in(&f.ww_lib, &["add", "-A"]);
    common::git_in(&f.ww_lib, &["commit", "-q", "-m", "moved on with git"]);

    let said = common::cli::describe(&common::cli::run(&["doctor"], &f.ww));
    assert!(said.contains("ended-outside-record"), "{said}");

    let from_elsewhere = common::cli::describe(&common::cli::run(&["doctor", "--fix"], &f.primary));
    assert!(
        !from_elsewhere.contains("[fixed] core: ended-outside-record"),
        "{from_elsewhere}"
    );
    assert!(record.exists(), "another workspace releases nothing of it");

    let fixed = common::cli::describe(&common::cli::run(&["doctor", "--fix"], &f.ww));
    assert!(
        fixed.contains("[fixed] core: ended-outside-record"),
        "{fixed}"
    );
    assert!(!record.exists(), "{fixed}");
    assert_eq!(
        common::git_in(&f.ww_lib, &["for-each-ref", "refs/rwv/backup/"]),
        backups,
        "what the carry kept stays listed"
    );
    let after = common::cli::describe(&common::cli::run(&["doctor"], &f.ww));
    assert!(!after.contains("ended-outside-record"), "{after}");
}

/// With the record that marks the checkout set back deleted by hand, the
/// checkout reads as an ordinary detached one holding its edits: no verb
/// names it set back, and nothing is lost, the carry's restore point still listed.
#[test]
fn a_set_back_checkout_whose_record_is_deleted_reads_as_detached_with_its_edits() {
    let f = fixture();
    set_back_by_a_walk_away(&f);
    let record = repoweave::path_spelling::printed_path(common::git_in(
        &f.ww_lib,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "rwv-record",
        ],
    ));
    std::fs::remove_file(&record).unwrap();

    let out = common::cli::run(&["lock"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsDirty);
    assert!(!stderr.contains("set back"), "{stderr}");
    assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("mine\n"));
    assert!(
        common::git_in(&f.ww_lib, &["for-each-ref", "refs/rwv/backup/"]).contains("/carry-"),
        "the carry's restore point stays listed"
    );
}

/// A set-back checkout whose index a killed git left locked: every verb
/// names the lock and offers only its removal then the merge; the flag run
/// over the lock prints git's own text, and once it is removed finishes.
#[test]
fn a_set_back_checkout_with_a_left_index_lock_names_it_and_offers_no_choice_that_fails_on_it() {
    let f = fixture();
    set_back_by_a_walk_away(&f);
    let lock = repoweave::path_spelling::printed_path(common::git_in(
        &f.ww_lib,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "index.lock",
        ],
    ));
    std::fs::write(&lock, "").unwrap();

    let out = common::cli::run(&["land"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsSetBack);
    assert!(common::names_path(&stderr, &lock), "{stderr}");
    assert!(
        stderr.contains("remove the lock on the VCS's record of the checkout"),
        "{stderr}"
    );
    assert!(!stderr.contains("set-aside-edited-drift"), "{stderr}");
    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);
    let stderr = common::cli::refused(&out, State::EditsSetBack);
    assert!(common::names_path(&stderr, &lock), "{stderr}");
    std::fs::remove_file(&lock).unwrap();
    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);
    let said = common::cli::describe(&out);
    assert!(said.contains("notes.txt did not merge"), "{said}");
}

/// A set-back checkout whose edit is marked for the next commit: every verb
/// offers dropping that mark, the file staying as it is, then the merge.
#[test]
fn a_set_back_checkout_with_a_marked_edit_offers_dropping_the_mark_first() {
    let f = fixture();
    set_back_by_a_walk_away(&f);
    common::git_in(&f.ww_lib, &["add", "notes.txt"]);

    let out = common::cli::run(&["land"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsSetBack);
    assert!(
        stderr.contains("drop what the VCS records for each listed path"),
        "{stderr}"
    );
    assert!(stderr.contains("notes.txt"), "{stderr}");
    assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("mine\n"));
}

/// Edits in a seat: `notes.txt` against a move of it, which conflicts, and
/// `README.md` beside it, which the move does not touch.
fn edited_against_a_move(f: &Fixture) {
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();
    std::fs::write(f.ww_lib.join("README.md"), "init\nmy readme edit\n").unwrap();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
}

/// The merge of a checkout whose edits have been resolved and committed finds
/// nothing to do and says so, so a killed run is finished by running it again.
#[test]
fn the_merge_run_again_on_a_resolved_checkout_says_it_is_already_resolved() {
    let f = fixture();
    edited_against_a_move(&f);
    common::cli::run(&merge(&f.ww_lib), &f.ww);
    common::git_in(&f.ww_lib, &["checkout", "--theirs", "--", "notes.txt"]);
    common::git_in(&f.ww_lib, &["add", "notes.txt"]);
    common::git_in(&f.ww_lib, &["commit", "-q", "-a", "-m", "mine"]);

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("already resolved; nothing to do"), "{said}");
    assert!(!said.contains("inapplicable-flag"), "{said}");
}

/// A carry's restore point marks each path the carry planned, and `--carried`
/// prints the version the carry planned for one: what it wrote there, conflict
/// included.
#[test]
fn a_carrys_restore_point_shows_what_the_carry_planned_for_a_path() {
    let f = fixture();
    edited_against_a_move(&f);
    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);
    let backup = carry_backup_named(&common::cli::describe(&out));

    let listed = common::cli::run(&["restore-point", "show", LIB, &backup], &f.ww);
    assert!(
        listed.status.success(),
        "{}",
        common::cli::describe(&listed)
    );
    let listing = String::from_utf8_lossy(&listed.stdout).into_owned();
    let line = |path: &str| {
        listing
            .lines()
            .find(|line| line.starts_with(&format!("{path}  ")))
            .unwrap_or_else(|| panic!("{path} is not listed:\n{listing}"))
            .to_owned()
    };
    assert!(line("notes.txt").ends_with(" (carried)"), "{listing}");

    let shown = common::cli::run(
        &[
            "restore-point",
            "show",
            LIB,
            &backup,
            "--carried",
            "--",
            "notes.txt",
        ],
        &f.ww,
    );
    assert!(shown.status.success(), "{}", common::cli::describe(&shown));
    let planned = String::from_utf8_lossy(&shown.stdout).into_owned();
    assert_eq!(
        read(&f.ww_lib.join("notes.txt")).as_deref(),
        Some(planned.as_str())
    );
    assert!(
        planned.contains("mine") && planned.contains("three"),
        "{planned}"
    );
}

/// A carry left conflicted names the restore point taken first, with the verbs that
/// show it and put the whole checkout back; run, the walk-away puts the
/// edits back over the conflict.
#[test]
fn a_conflicted_carry_names_the_backup_that_puts_the_edits_back() {
    let f = fixture();
    edited_against_a_move(&f);

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("notes.txt did not merge"), "{said}");
    let backup = carry_backup_named(&said);
    assert!(
        said.contains(&format!("rwv restore-point show {LIB} {backup}")),
        "{said}"
    );
    let shown = common::cli::run(&["restore-point", "show", LIB, &backup], &f.ww);
    assert!(shown.status.success(), "{}", common::cli::describe(&shown));
    let restored = common::cli::run(
        &["restore-point", "restore", LIB, &backup, "--whole"],
        &f.ww,
    );
    assert!(
        restored.status.success(),
        "{}",
        common::cli::describe(&restored)
    );
    assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("mine\n"));
    assert_eq!(
        read(&f.ww_lib.join("README.md")).as_deref(),
        Some("init\nmy readme edit\n")
    );
}

/// Under `safe.bareRepository=explicit`, the setting that refuses to find a
/// bare repository from the directory git runs in, a carry runs as it does
/// anywhere: it names every repository it reads.
#[test]
fn a_carry_under_explicit_bare_repository_discovery_runs_and_walks_back() {
    let f = fixture();
    edited_against_a_move(&f);
    let explicit = common::git_config_env(&[("safe.bareRepository", "explicit")]);
    let run = |args: &[&str]| {
        common::rwv()
            .args(args)
            .current_dir(&f.ww)
            .envs(explicit.clone())
            .output()
            .unwrap()
    };

    let out = run(&merge(&f.ww_lib));

    let said = common::cli::describe(&out);
    assert!(said.contains("notes.txt did not merge"), "{said}");
    let backup = carry_backup_named(&said);
    let restored = run(&["restore-point", "restore", LIB, &backup, "--whole"]);
    assert!(
        restored.status.success(),
        "{}",
        common::cli::describe(&restored)
    );
    assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("mine\n"));
    assert_eq!(
        read(&f.ww_lib.join("README.md")).as_deref(),
        Some("init\nmy readme edit\n")
    );
}

/// The seat's `rwv.lock` and its branch's, each given a whitespace edit on
/// the same line: text that conflicts, and locks that agree.
fn a_lock_edited_on_one_line_by_both_sides(f: &Fixture) -> PathBuf {
    let ww_project = f.ww.join("projects").join(PROJECT);
    let carried_lock = ww_project.join("rwv.lock");
    let had = std::fs::read_to_string(&carried_lock).unwrap();
    let spaced = |pad: &str| {
        let mut lines: Vec<String> = had.lines().map(str::to_owned).collect();
        lines[1].push_str(pad);
        format!("{}\n", lines.join("\n"))
    };
    // raw lock bytes: a whitespace edit on one line, which the builder writes no other way
    std::fs::write(&carried_lock, spaced(" ")).unwrap();
    std::fs::create_dir_all(&f.scratch).unwrap();
    let elsewhere = f.scratch.join("project-elsewhere");
    common::git_in(
        &f.primary_project,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            elsewhere.to_str().unwrap(),
            "ww/project",
        ],
    );
    // raw lock bytes: the moved side's whitespace edit on the same line
    std::fs::write(elsewhere.join("rwv.lock"), spaced("  ")).unwrap();
    common::git_in(&elsewhere, &["commit", "-q", "-am", "moved elsewhere"]);
    let moved = common::git_in(&elsewhere, &["rev-parse", "HEAD"]);
    common::git_in(&elsewhere, &["update-ref", "refs/heads/ww/project", &moved]);
    common::git_in(
        &f.primary_project,
        &["worktree", "remove", elsewhere.to_str().unwrap()],
    );

    carried_lock
}

/// The project repo's `rwv.lock`, edited in the seat on a line its branch
/// changed elsewhere, is carried through the merge driver `.gitattributes`
/// assigns it: the two sides conflict as text and agree as a lock, so the
/// carry merges it with no conflict to resolve.
#[test]
fn a_carried_lock_edited_on_a_moved_line_merges_through_its_driver() {
    let f = fixture();
    let carried_lock = a_lock_edited_on_one_line_by_both_sides(&f);
    let out = common::cli::run(&merge(&f.ww_project()), &f.ww);

    let said = common::cli::describe(&out);
    assert!(
        said.contains("the edits were carried onto ww/project"),
        "{said}"
    );
    assert!(!said.contains("rwv.lock did not merge"), "{said}");
    let merged = std::fs::read_to_string(&carried_lock).unwrap();
    assert!(!merged.contains("<<<<<<<"), "{merged}\n{said}");
    repoweave::manifest::LockFile::from_json_str(&merged)
        .unwrap_or_else(|e| panic!("the carried lock does not parse ({e}):\n{merged}"));
}

/// A lock merge driver that fails says why, and the carry passes on what it
/// said beside the conflict it leaves.
#[test]
fn a_carried_lock_whose_merge_driver_fails_says_what_the_driver_said() {
    let f = fixture();
    a_lock_edited_on_one_line_by_both_sides(&f);
    let drivers = f.scratch.join("broken-driver");
    std::fs::create_dir_all(&drivers).unwrap();
    common::write_executable(
        &drivers.join("rwv"),
        "#!/bin/sh\necho 'the broken driver could not read its sides' >&2\nexit 2\n",
    );
    let mut path = vec![drivers];
    path.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));

    let out = common::rwv()
        .args(merge(&f.ww_project()))
        .current_dir(&f.ww)
        .env("PATH", std::env::join_paths(path).unwrap())
        .output()
        .unwrap();

    let said = common::cli::describe(&out);
    if cfg!(all(windows, feature = "jj-engine")) {
        assert!(!said.contains("rwv.lock did not merge"), "{said}");
        assert!(!said.contains("the broken driver"), "{said}");
        return;
    }
    assert!(said.contains("rwv.lock did not merge"), "{said}");
    assert!(
        said.contains("what the merge said: the broken driver could not read its sides"),
        "{said}"
    );
}

/// A carry that conflicts writes nothing to the stash list every worktree
/// shares, on any git: an entry the operator made stays, and none is added
/// or named.
#[test]
fn a_conflicted_carry_leaves_the_stash_as_it_was() {
    let f = fixture();
    std::fs::write(f.ww_lib.join("spare.txt"), "stashed by hand\n").unwrap();
    common::git_in(
        &f.ww_lib,
        &["stash", "push", "-q", "-m", "mine", "--", "spare.txt"],
    );
    let before = stashes(&f.ww_lib);
    edited_against_a_move(&f);

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("notes.txt did not merge"), "{said}");
    assert_eq!(stashes(&f.ww_lib), before, "{said}");
    assert!(!said.contains("stash"), "{said}");
}

/// A file marked assume-unchanged that the move does not touch keeps its
/// content through the merge.
#[test]
fn a_merge_keeps_an_assume_unchanged_file_the_move_does_not_touch() {
    let f = fixture();
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();
    std::fs::write(f.ww_lib.join("README.md"), "init\nmy readme edit\n").unwrap();
    common::git_in(
        &f.ww_lib,
        &["update-index", "--assume-unchanged", "README.md"],
    );
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("notes.txt did not merge"), "{said}");
    assert_eq!(
        read(&f.ww_lib.join("README.md")).as_deref(),
        Some("init\nmy readme edit\n"),
        "{said}"
    );
}

/// An untracked directory standing where an edit removed a tracked file: git
/// before 2.55 refuses the merge, git from 2.55 replaces the directory with
/// the file. Either way the restore point taken first holds what the directory
/// held, and the printed line puts it back.
#[test]
fn an_untracked_directory_where_an_edit_removed_a_file_is_held_by_the_backup() {
    let f = fixture();
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();
    std::fs::remove_file(f.ww_lib.join("spare.txt")).unwrap();
    std::fs::create_dir_all(f.ww_lib.join("spare.txt")).unwrap();
    std::fs::write(f.ww_lib.join("spare.txt/precious"), "precious\n").unwrap();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    let backup = backup_tip(&f, &carry_backup_named(&said));
    assert_eq!(
        common::git_in(
            &f.ww_lib,
            &["show", &format!("{backup}:spare.txt/precious")]
        ),
        "precious",
        "{said}"
    );
    assert!(said.contains(&backup[..12]), "{said}");
    if read(&f.ww_lib.join("spare.txt/precious")).is_none() {
        let restored = run_printed(&said, "restore --source", &f.ww);
        assert!(
            restored.status.success(),
            "{}",
            common::cli::describe(&restored)
        );
    }
    assert_eq!(
        read(&f.ww_lib.join("spare.txt/precious")).as_deref(),
        Some("precious\n"),
        "{said}"
    );
}

/// A carry runs no post-checkout hook: it is not a checkout the operator
/// asked for.
#[cfg(unix)]
#[test]
fn a_carry_runs_no_post_checkout_hook() {
    let f = fixture();
    edited_against_a_move(&f);
    let hooks = common::git_in(
        &f.ww_lib,
        &["rev-parse", "--path-format=absolute", "--git-path", "hooks"],
    );
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = Path::new(&hooks).join("post-checkout");
    common::write_executable(&hook, "#!/bin/sh\necho hooked >> README.md\n");

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("notes.txt did not merge"), "{said}");
    assert_eq!(
        read(&f.ww_lib.join("README.md")).as_deref(),
        Some("init\nmy readme edit\n"),
        "{said}"
    );
}

/// `notes.txt` and `sub/x` both moved and edited, and the merge of them run
/// while nothing may write in `sub`.
#[cfg(unix)]
fn carried_over_a_directory_nothing_may_write(f: &Fixture) -> std::process::Output {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(f.ww_lib.join("sub")).unwrap();
    commit_file(&f.ww_lib, "sub/x", "x\n", "sub");
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::write(elsewhere.join("sub/x"), "x moved\n").unwrap();
    });
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();
    std::fs::write(f.ww_lib.join("sub/x"), "x edited\n").unwrap();
    let sub = f.ww_lib.join("sub");
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o555)).unwrap();

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
    out
}

/// A carry stopped by a directory nothing may write is interrupted, offering
/// its finish and its walk-away; once the directory is writable the printed
/// walk-away puts back what the edits held there.
#[cfg(not(feature = "jj-engine"))]
#[cfg(unix)]
#[test]
fn a_carry_stopped_by_an_unwritable_directory_names_its_finish_and_its_walk_away() {
    let f = fixture();

    let out = carried_over_a_directory_nothing_may_write(&f);

    let stderr = common::cli::refused(&out, State::EditsCarryInterrupted);
    assert!(
        stderr.contains("rwv doctor --fix --merge-edited-drift"),
        "{stderr}"
    );
    let out = run_printed(&stderr, "--whole", &f.ww);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("mine\n"));
    assert_eq!(read(&f.ww_lib.join("sub/x")).as_deref(), Some("x edited\n"));
}

/// A carry that a directory nothing may write stops is put back whole, naming
/// the file; run again once the directory is writable, it carries the edits.
#[cfg(unix)]
#[cfg(feature = "jj-engine")]
#[test]
fn a_carry_that_cannot_write_a_file_is_put_back_whole_and_carries_once_it_can() {
    let f = fixture();

    let out = carried_over_a_directory_nothing_may_write(&f);

    let said = common::cli::describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("sub/x"), "{said}");
    assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("mine\n"));
    assert_eq!(read(&f.ww_lib.join("sub/x")).as_deref(), Some("x edited\n"));
    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);
    let said = common::cli::describe(&out);
    assert!(on_branch(&f.ww_lib), "{said}");
    for (file, mine, moved) in [
        ("notes.txt", "mine", "three"),
        ("sub/x", "x edited", "x moved"),
    ] {
        let held = read(&f.ww_lib.join(file)).unwrap();
        assert!(
            held.contains(mine) && held.contains(moved),
            "{said}\n{held}"
        );
    }
}

/// Something untracked where the move adds a file or a directory holds the
/// checkout with the move-aside choice alone, and no verb records around it;
/// once moved aside, the merge brings the move's files in.
#[test]
fn untracked_content_where_the_move_adds_a_path_holds_the_checkout_until_moved_aside() {
    let f = fixture();
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::write(elsewhere.join("todo"), "theirs\n").unwrap();
        std::fs::create_dir_all(elsewhere.join("cfg")).unwrap();
        std::fs::write(elsewhere.join("cfg/a.txt"), "theirs\n").unwrap();
    });
    std::fs::create_dir_all(f.ww_lib.join("todo")).unwrap();
    std::fs::write(f.ww_lib.join("todo/mine.txt"), "my notes\n").unwrap();
    std::fs::write(f.ww_lib.join("cfg"), "my cfg\n").unwrap();

    let out = common::cli::run(&["lock"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsMovedAndEdited);
    assert!(!common::cli::prose(&stderr).contains("commit"), "{stderr}");
    assert!(stderr.contains("move out of the way"), "{stderr}");
    assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("two\n"));
    std::fs::rename(f.ww_lib.join("todo"), f.scratch.join("todo")).unwrap();
    std::fs::rename(f.ww_lib.join("cfg"), f.scratch.join("cfg")).unwrap();
    let out = run_printed(&stderr, "merge-edited-drift", &f.ww);
    let said = common::cli::describe(&out);
    assert!(said.contains("refreshed drift"), "{said}");
    assert!(!said.contains("inapplicable-flag"), "{said}");
    assert_eq!(read(&f.ww_lib.join("todo")).as_deref(), Some("theirs\n"));
    assert_eq!(
        read(&f.ww_lib.join("notes.txt")).as_deref(),
        Some("three\n")
    );
}

/// A both-file below a link: the first refusal offers the move-aside alone,
/// and nothing is written through the link.
#[cfg(unix)]
#[test]
fn a_file_moved_and_edited_below_a_link_is_offered_the_move_aside_first() {
    let f = fixture();
    let outside = f.scratch.join("outside");
    std::fs::create_dir_all(f.ww_lib.join("d")).unwrap();
    commit_file(&f.ww_lib, "d/f.txt", "one\ntwo\nthree\n", "d");
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("d/f.txt"), "one\ntwo\nTHREE\n").unwrap();
    });
    std::fs::rename(f.ww_lib.join("d"), &outside).unwrap();
    std::os::unix::fs::symlink(&outside, f.ww_lib.join("d")).unwrap();
    std::fs::write(outside.join("f.txt"), "mine\ntwo\nthree\n").unwrap();

    let out = common::cli::run(&["lock"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsMovedAndEdited);
    let choices = choice_lines(&stderr);
    assert!(choices.iter().all(|l| !l.contains("set-aside")), "{stderr}");
    assert!(stderr.contains("move out of the way"), "{stderr}");
    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);
    common::cli::refused(&out, State::EditsMovedAndEdited);
    assert_eq!(
        read(&outside.join("f.txt")).as_deref(),
        Some("mine\ntwo\nthree\n")
    );
}

/// The restore point a set-aside's report names, by its ref.
fn set_aside_backup(said: &str) -> String {
    let named = "set aside as restore point ";
    let at = said
        .find(named)
        .unwrap_or_else(|| panic!("no set-aside restore point named:\n{said}"));
    let name = said[at + named.len()..]
        .split_whitespace()
        .next()
        .unwrap()
        .trim_end_matches(',');
    format!("refs/rwv/backup/{name}")
}

/// A link both moved and edited stays a link under the set-aside: the
/// moved tip's link stands, and the set-aside restore point keeps the operator's.
#[cfg(unix)]
#[test]
fn a_link_moved_and_edited_stays_a_link_when_set_aside() {
    let f = fixture();
    std::os::unix::fs::symlink("a", f.ww_lib.join("link")).unwrap();
    common::git_in(&f.ww_lib, &["add", "link"]);
    common::git_in(&f.ww_lib, &["commit", "-q", "-m", "link"]);
    f.move_with("ww/project", |elsewhere| {
        std::fs::remove_file(elsewhere.join("link")).unwrap();
        std::os::unix::fs::symlink("b", elsewhere.join("link")).unwrap();
    });
    std::fs::remove_file(f.ww_lib.join("link")).unwrap();
    std::os::unix::fs::symlink("c", f.ww_lib.join("link")).unwrap();

    let out = common::cli::run(&set_aside(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("set aside as"), "{said}");
    assert_eq!(
        std::fs::read_link(f.ww_lib.join("link")).unwrap(),
        PathBuf::from("b"),
        "{said}"
    );
    assert_eq!(
        common::git_in(&f.ww_lib, &["status", "--porcelain"]),
        "",
        "{said}"
    );
    let backup = set_aside_backup(&said);
    assert_eq!(
        common::git_in(&f.ww_lib, &["cat-file", "-p", &format!("{backup}:link")]),
        "c",
        "{said}"
    );
}

/// A sparse checkout whose move changes a path outside the sparse set:
/// the refresh updates that entry and writes no file, and no verb is left
/// with drift it cannot refresh.
#[test]
fn a_move_outside_the_sparse_set_is_refreshed() {
    let f = fixture();
    std::fs::create_dir_all(f.ww_lib.join("out")).unwrap();
    commit_file(&f.ww_lib, "out/b.txt", "o\n", "out");
    common::git_in(
        &f.ww_lib,
        &["sparse-checkout", "set", "--no-cone", "/*", "!/out/"],
    );
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("out/b.txt"), "o2\n").unwrap();
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
    });

    let out = common::cli::run(&["lock"], &f.ww);

    let said = common::cli::describe(&out);
    assert!(out.status.success(), "{said}");
    assert_eq!(
        read(&f.ww_lib.join("notes.txt")).as_deref(),
        Some("three\n")
    );
    assert!(!f.ww_lib.join("out/b.txt").exists(), "{said}");
    assert_eq!(common::git_in(&f.ww_lib, &["show", ":out/b.txt"]), "o2");
}

/// A carry in a checkout with `core.symlinks=false`, where git writes a
/// symlink as a plain file holding its target, reads that file as the symlink
/// it stands for: the carry neither reports nor writes it.
#[test]
fn a_carry_with_symlinks_off_leaves_a_symlink_written_as_a_file_alone() {
    let f = fixture_with_lib_config(&[("core.symlinks", "false")]);
    std::fs::write(f.ww_lib.join("link"), "README.md").unwrap();
    let blob = common::git_in(&f.ww_lib, &["hash-object", "-w", "link"]);
    common::git_in(
        &f.ww_lib,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("120000,{blob},link"),
        ],
    );
    common::git_in(&f.ww_lib, &["commit", "-q", "-m", "a symlink"]);
    assert_eq!(
        common::git_in(&f.ww_lib, &["status", "--porcelain"]),
        "",
        "fixture check: git reads the file as the symlink"
    );
    edited_against_a_move(&f);

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("notes.txt did not merge"), "{said}");
    assert!(!said.contains("link did not merge"), "{said}");
    assert_eq!(read(&f.ww_lib.join("link")).as_deref(), Some("README.md"));
    let status = common::git_in(&f.ww_lib, &["status", "--porcelain"]);
    assert!(
        !status.lines().any(|line| line.ends_with(" link")),
        "{status}"
    );
}

/// A carry that cannot write a file another process holds open without
/// sharing, as Windows refuses a write to it, names the file and stops; run
/// again once the file is let go, it finishes.
#[cfg(windows)]
#[test]
fn a_carry_held_off_a_file_another_process_locks_finishes_once_it_is_let_go() {
    use std::os::windows::fs::OpenOptionsExt;
    let f = fixture();
    edited_against_a_move(&f);
    f.move_from_elsewhere("ww/project", "spare.txt", "three-spare\n");
    let locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(f.ww_lib.join("spare.txt"))
        .unwrap();

    let stands = || {
        let refs = common::git_in(&f.ww_lib, &["for-each-ref"]);
        (refs, read(&f.ww_lib.join("notes.txt")))
    };
    let before = stands();

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("spare.txt"), "{said}");
    if cfg!(feature = "jj-engine") {
        assert_eq!(stands(), before, "{said}");
    }
    drop(locked);
    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);
    let said = common::cli::describe(&out);
    assert_eq!(
        read(&f.ww_lib.join("spare.txt")).as_deref(),
        Some("three-spare\n"),
        "{said}"
    );
    let notes = read(&f.ww_lib.join("notes.txt")).unwrap();
    assert!(
        notes.contains("mine") && notes.contains("three"),
        "{notes}\n{said}"
    );
}

/// A carry whose move adds a path longer than Windows' `MAX_PATH`, in a
/// checkout with `core.longpaths` off, names the path and stops; run again
/// with `core.longpaths` on, it finishes. Git refuses the path itself, so the
/// row holds under Wine too, whose own calls take any length. Git names the
/// first directory past its 248-character limit for creating one, which
/// moves with the length of the temporary directory's path. The jj engine could
/// write the path, and refuses as git does: git would read it as deleted.
#[cfg(windows)]
#[test]
fn a_carry_held_off_a_path_too_long_finishes_once_core_longpaths_is_set() {
    let f = fixture();
    let deep: Vec<String> = (0..4).map(|n| format!("{n}{}", "d".repeat(59))).collect();
    let long = format!("{}/long.txt", deep.join("/"));
    edited_against_a_move(&f);
    common::git_in(&f.primary_lib, &["config", "core.longpaths", "true"]);
    f.move_with("ww/project", |elsewhere| {
        let file = elsewhere.join(&long);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "far down\n").unwrap();
    });
    common::git_in(&f.ww_lib, &["config", "core.longpaths", "false"]);
    assert!(
        f.ww_lib.join(&long).to_str().unwrap().len() > 260,
        "fixture check: the path is past MAX_PATH"
    );

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains(&deep[0]), "{said}");
    #[cfg(feature = "jj-engine")]
    {
        let lib = repoweave::path_spelling::command_word(&f.primary_lib);
        let way_out = format!("`git -C {lib} config core.longpaths true`");
        assert!(said.contains(&way_out), "no {way_out} in:\n{said}");
        assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("mine\n"));
        assert!(!f.ww_lib.join(&deep[0]).exists(), "{said}");
    }
    common::git_in(&f.ww_lib, &["config", "core.longpaths", "true"]);
    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);
    let said = common::cli::describe(&out);
    assert_eq!(
        read(&f.ww_lib.join(&long)).as_deref(),
        Some("far down\n"),
        "{said}"
    );
    let notes = read(&f.ww_lib.join("notes.txt")).unwrap();
    assert!(
        notes.contains("mine") && notes.contains("three"),
        "{notes}\n{said}"
    );
}

/// A carry into a sparse checkout: the edit inside the sparse set is carried
/// onto the moved tip, the path outside it takes the move's version in its
/// record with no file written and its skip-worktree flag kept, and a path
/// the move adds outside the set is recorded skipped, not written.
#[test]
fn a_carry_into_a_sparse_checkout_keeps_the_paths_outside_its_set_unwritten() {
    let f = fixture();
    std::fs::create_dir_all(f.ww_lib.join("out")).unwrap();
    commit_file(&f.ww_lib, "out/b.txt", "o\n", "out");
    common::git_in(
        &f.ww_lib,
        &["sparse-checkout", "set", "--no-cone", "/*", "!/out/"],
    );
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("out/b.txt"), "o2\n").unwrap();
        std::fs::write(elsewhere.join("out/new.txt"), "added\n").unwrap();
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
    });

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(
        said.contains("the edits were carried onto ww/project"),
        "{said}"
    );
    assert!(said.contains("notes.txt did not merge"), "{said}");
    let notes = read(&f.ww_lib.join("notes.txt")).unwrap();
    assert!(notes.contains("mine") && notes.contains("three"), "{notes}");
    for outside in ["out/b.txt", "out/new.txt"] {
        assert!(!f.ww_lib.join(outside).exists(), "{outside}: {said}");
        assert!(
            common::git_in(&f.ww_lib, &["ls-files", "-t", outside]).starts_with("S "),
            "{outside} keeps its skip-worktree flag: {said}"
        );
    }
    assert_eq!(common::git_in(&f.ww_lib, &["show", ":out/b.txt"]), "o2");
    assert_eq!(
        common::git_in(&f.ww_lib, &["show", ":out/new.txt"]),
        "added"
    );
}

/// A landing refused before it knows its target reads drift without
/// refreshing it: pure drift gets no `edits` line, and an edit beside it is
/// listed with the refresh as its one choice, never a commit.
#[test]
fn a_landing_refused_before_its_target_lists_no_drift_as_edits() {
    let f = fixture();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");

    let out = common::cli::run(&["land", "--target", "nosuch"], &f.ww);

    let said = common::cli::describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(!said.contains(": edits "), "{said}");
    assert!(!said.contains("commit your edits"), "{said}");
    assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("two\n"));

    std::fs::write(f.ww_lib.join("README.md"), "edited\n").unwrap();
    let out = common::cli::run(&["land", "--target", "nosuch"], &f.ww);
    let stderr = common::cli::refused(&out, State::EditsDriftLeftInPlace);
    assert_eq!(
        listing_under(&stderr, "edits drift left in place"),
        vec!["README.md".to_owned()],
        "{stderr}"
    );
    assert!(!stderr.contains("commit your edits"), "{stderr}");
    let out = run_printed(&stderr, "rwv doctor --fix", &f.ww);
    assert!(
        common::cli::describe(&out).contains("refreshed drift"),
        "{}",
        common::cli::describe(&out)
    );
    let out = common::cli::run(&["land", "--target", "nosuch"], &f.ww);
    let stderr = common::cli::refused(&out, State::EditsDirty);
    assert_eq!(
        listing_under(&stderr, "edits dirty"),
        vec!["README.md".to_owned()],
        "{stderr}"
    );
}

/// A tracked name that is not UTF-8 beside drift elsewhere: the drift is
/// read and refreshed, and an edit beside it is judged as any other.
#[cfg(not(feature = "jj-engine"))]
#[cfg(target_os = "linux")]
#[test]
fn drift_beside_a_name_that_is_not_utf8_is_read_and_refreshed() {
    use std::os::unix::ffi::OsStrExt;
    let f = fixture();
    let odd = std::ffi::OsStr::from_bytes(b"caf\xe9.txt");
    std::fs::write(f.ww_lib.join(odd), "x\n").unwrap();
    common::git_in(&f.ww_lib, &["add", "-A"]);
    common::git_in(&f.ww_lib, &["commit", "-q", "-m", "odd name"]);
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    std::fs::write(f.ww_lib.join("README.md"), "edited\n").unwrap();

    let out = common::cli::run(&["lock"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsDirty);
    assert!(stderr.contains("refreshed drift"), "{stderr}");
    assert_eq!(edits_listing(&stderr), vec!["README.md".to_owned()]);
    assert_eq!(
        read(&f.ww_lib.join("notes.txt")).as_deref(),
        Some("three\n")
    );
}

/// Drift at a name that is not UTF-8 cannot be read: every verb refuses with
/// no commit, offering the stash that keeps every difference, and once that
/// has run as printed the verb proceeds.
#[cfg(not(feature = "jj-engine"))]
#[cfg(target_os = "linux")]
#[test]
fn drift_at_a_name_that_is_not_utf8_is_exited_by_the_printed_stash() {
    use std::os::unix::ffi::OsStrExt;
    let f = fixture();
    let odd = std::ffi::OsStr::from_bytes(b"caf\xe9.txt");
    std::fs::write(f.ww_lib.join(odd), "x\n").unwrap();
    common::git_in(&f.ww_lib, &["add", "-A"]);
    common::git_in(&f.ww_lib, &["commit", "-q", "-m", "odd name"]);
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join(odd), "x2\n").unwrap();
    });

    for verb in [&["lock"][..], &["land"]] {
        let out = common::cli::run(verb, &f.ww);
        let stderr = common::cli::refused(&out, State::EditsDriftLeftInPlace);
        assert!(stderr.contains("could not be read"), "{verb:?}:\n{stderr}");
        assert!(
            !common::cli::prose(&stderr).contains("commit"),
            "{verb:?}:\n{stderr}"
        );
    }
    let said = common::cli::describe(&common::cli::run(&["doctor"], &f.ww));
    assert!(said.contains("could not be read"), "{said}");
    assert!(!said.contains("commit them if they are yours"), "{said}");
    let out = common::cli::run(&["lock"], &f.ww);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let out = run_printed(&stderr, "stash push", &f.ww);
    assert!(out.status.success(), "{}", common::cli::describe(&out));

    let out = common::cli::run(&["lock"], &f.ww);

    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(std::fs::read(f.ww_lib.join(odd)).unwrap(), b"x2\n".to_vec());
}

/// A name that is not UTF-8 is one the jj engine does not take: every verb
/// that reads the checkout names the file and the engine that takes it, and
/// writes nothing.
#[cfg(target_os = "linux")]
#[cfg(feature = "jj-engine")]
#[test]
fn a_checkout_holding_a_name_that_is_not_utf8_is_refused_by_that_name() {
    use std::os::unix::ffi::OsStrExt;
    let f = fixture();
    let odd = std::ffi::OsStr::from_bytes(b"caf\xe9.txt");
    std::fs::write(f.ww_lib.join(odd), "x\n").unwrap();
    common::git_in(&f.ww_lib, &["add", "-A"]);
    common::git_in(&f.ww_lib, &["commit", "-q", "-m", "odd name"]);
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join(odd), "x2\n").unwrap();
    });
    let before = common::git_in(&f.ww_lib, &["status", "--porcelain"]);

    for verb in ["lock", "land"] {
        let said = common::cli::describe(&common::cli::run(&[verb], &f.ww));
        assert!(
            said.contains(r#""caf\xe9.txt", which is not UTF-8"#),
            "{said}"
        );
        assert!(said.contains("the git engine handles it"), "{said}");
    }

    assert_eq!(std::fs::read(f.ww_lib.join(odd)).unwrap(), b"x\n".to_vec());
    assert_eq!(
        common::git_in(&f.ww_lib, &["status", "--porcelain"]),
        before
    );
}

/// With the set-back record gone, the `dirty` refusal's commit, made on the
/// detached HEAD, records the edit alone on the tip the files hold; `rwv
/// update` then leaves the checkout and names the commit, which no branch
/// reaches, as `detached with unpushed commits`.
#[test]
fn a_commit_made_where_the_set_back_record_is_gone_records_the_edit_alone() {
    let f = fixture();
    set_back_by_a_walk_away(&f);
    let at = common::git_in(&f.ww_lib, &["rev-parse", "HEAD"]);
    std::fs::remove_file(repoweave::path_spelling::printed_path(common::git_in(
        &f.ww_lib,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "rwv-record",
        ],
    )))
    .unwrap();
    let out = common::cli::run(&["lock"], &f.ww);
    let stderr = common::cli::refused(&out, State::EditsDirty);
    let line = stderr
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("git -C ") && l.ends_with(" commit --all -m <message>"))
        .unwrap_or_else(|| panic!("{stderr}"))
        .replace("<message>", "mine");
    let words: Vec<&str> = line.split_whitespace().collect();
    let ran = crate::common::cleared_env::command(words[0])
        .args(&words[1..])
        .output()
        .unwrap();
    assert!(ran.status.success(), "{}", common::cli::describe(&ran));
    assert_eq!(common::git_in(&f.ww_lib, &["rev-parse", "HEAD^"]), at);
    assert_eq!(
        common::git_in(&f.ww_lib, &["diff", "--name-only", "HEAD^", "HEAD"]),
        "notes.txt"
    );
    let mine = common::git_in(&f.ww_lib, &["rev-parse", "HEAD"]);

    let out = common::cli::run(&["update"], &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("detached with unpushed commits"), "{said}");
    assert!(said.contains(&mine[..12]), "{said}");
    assert_eq!(
        common::git_in(&f.ww_lib, &["rev-parse", "HEAD"]),
        mine,
        "{said}"
    );
}

// ---------------------------------------------------------------------------
// The project repo's own drift, before a verb commits there
// ---------------------------------------------------------------------------

const MOVED_NOTE: &str = "# moved note\n";

impl Fixture {
    fn ww_project(&self) -> PathBuf {
        self.ww.join("projects").join(PROJECT)
    }

    /// Moves the workweave's project branch forward by one commit that
    /// `change` makes in a checkout of its own.
    fn move_project_with(&self, change: impl FnOnce(&Path)) -> String {
        let elsewhere = self.scratch.join("project-elsewhere");
        common::git_in(
            &self.primary_project,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                elsewhere.to_str().unwrap(),
                "ww/project",
            ],
        );
        change(&elsewhere);
        common::git_in(&elsewhere, &["add", "-A"]);
        common::git_in(&elsewhere, &["commit", "-q", "-m", "moved elsewhere"]);
        let moved = common::git_in(&elsewhere, &["rev-parse", "HEAD"]);
        common::git_in(&elsewhere, &["update-ref", "refs/heads/ww/project", &moved]);
        common::git_in(
            &self.primary_project,
            &["worktree", "remove", elsewhere.to_str().unwrap()],
        );
        moved
    }

    /// The project branch moves under the workweave, appending a note to
    /// `rwv.toml` and adding `NOTES.md`.
    fn move_project_manifest(&self) -> String {
        self.move_project_with(|elsewhere| {
            let manifest = elsewhere.join("rwv.toml");
            let mut text = std::fs::read_to_string(&manifest).unwrap();
            text.push_str(MOVED_NOTE);
            std::fs::write(&manifest, text).unwrap();
            std::fs::write(elsewhere.join("NOTES.md"), "notes\n").unwrap();
        })
    }
}

fn committed_manifest(project: &Path) -> String {
    common::git_in(project, &["show", "HEAD:rwv.toml"])
}

/// `rwv lock --commit` over a project repo whose branch moved under it, with
/// no edit there: the drift is refreshed before the manifest is read, and
/// the commit carries the lock alone, the move's lines kept.
#[test]
fn lock_commit_over_a_moved_project_branch_refreshes_it_and_commits_the_lock_alone() {
    let f = fixture();
    let moved = f.move_project_manifest();
    let project = f.ww_project();

    let out = common::cli::run(&["lock", "--commit"], &f.ww);

    let said = common::cli::describe(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("refreshed drift"), "{said}");
    assert_eq!(
        common::git_in(&project, &["rev-parse", "HEAD^"]),
        moved,
        "{said}"
    );
    assert_eq!(
        common::git_in(&project, &["diff", "--name-only", "HEAD^", "HEAD"]),
        "rwv.lock",
        "{said}"
    );
    assert!(
        committed_manifest(&project).contains(MOVED_NOTE.trim()),
        "{said}"
    );
    assert_eq!(read(&project.join("NOTES.md")).as_deref(), Some("notes\n"));
    assert_eq!(common::git_in(&project, &["status", "--porcelain"]), "");
}

/// Plain `rwv lock` refreshes the project repo's drift too.
#[test]
fn lock_over_a_moved_project_branch_refreshes_it() {
    let f = fixture();
    f.move_project_manifest();
    let project = f.ww_project();

    let out = common::cli::run(&["lock"], &f.ww);

    let said = common::cli::describe(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("refreshed drift"), "{said}");
    assert!(
        read(&project.join("rwv.toml"))
            .unwrap()
            .contains(MOVED_NOTE.trim()),
        "{said}"
    );
    assert_eq!(
        common::git_in(
            &project,
            &["status", "--porcelain", "--", "rwv.toml", "NOTES.md"]
        ),
        "",
        "{said}"
    );
}

/// An edit of the operator's own in a `rwv.toml` the move also changed: both
/// lock verbs refuse it as moved and edited, commit nothing, and the printed
/// merge brings the edit onto the moved tip, after which the commit keeps
/// both.
#[test]
fn a_project_manifest_moved_and_edited_is_held_until_merged() {
    let f = fixture();
    let moved = f.move_project_manifest();
    let project = f.ww_project();
    let manifest = project.join("rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, format!("# mine\n{text}")).unwrap();

    for verb in [&["lock"][..], &["lock", "--commit"]] {
        let out = common::cli::run(verb, &f.ww);
        let stderr = common::cli::refused(&out, State::EditsMovedAndEdited);
        assert!(
            listing_under(&stderr, "edits moved and edited").contains(&"rwv.toml".to_owned()),
            "{verb:?}:\n{stderr}"
        );
        assert!(
            !common::cli::prose(&stderr).contains("commit"),
            "{verb:?}:\n{stderr}"
        );
        assert_eq!(common::git_in(&project, &["rev-parse", "HEAD"]), moved);
    }
    let out = common::cli::run(&["lock", "--commit"], &f.ww);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let out = run_printed(&stderr, "merge-edited-drift", &f.ww);
    let said = common::cli::describe(&out);
    assert!(
        said.contains("drift in projects/app") && said.contains("the edits were carried onto"),
        "{said}"
    );

    let out = common::cli::run(&["lock", "--commit"], &f.ww);

    let said = common::cli::describe(&out);
    assert!(out.status.success(), "{said}");
    let committed = committed_manifest(&project);
    assert!(
        committed.contains("# mine") && committed.contains(MOVED_NOTE.trim()),
        "{committed}\n{said}"
    );
    assert!(
        common::git_in(&project, &["ls-files", "--", "NOTES.md"]) == "NOTES.md"
            && common::git_in(&project, &["status", "--porcelain", "--", "NOTES.md"]).is_empty(),
        "{said}"
    );
}

/// The move is another workspace's member add: the manifest and lock gain an
/// entry. `rwv lock --commit` here never commits the entry's removal.
#[test]
fn a_member_added_by_a_move_of_the_project_branch_is_not_removed_by_lock_commit() {
    let f = fixture();
    let url = common::file_url(&f.primary_lib);
    let added = "github/acme/other";
    f.move_project_with(|elsewhere| {
        let manifest = elsewhere.join("rwv.toml");
        let mut text = std::fs::read_to_string(&manifest).unwrap();
        text.push_str(&format!(
            "\n[repositories.\"{added}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\n\
             role = \"reference\"\n"
        ));
        std::fs::write(&manifest, text).unwrap();
    });
    let project = f.ww_project();

    let out = common::cli::run(&["lock", "--commit"], &f.ww);

    let said = common::cli::describe(&out);
    assert!(committed_manifest(&project).contains(added), "{said}");
    assert!(
        read(&project.join("rwv.toml")).unwrap().contains(added),
        "{said}"
    );
}

/// `rwv pull`, `rwv update --remote` and `rwv cherry-pick` judge the project
/// repo's drift before they read its manifest: an edit of `rwv.toml` the
/// branch's move also changed refuses each as moved and edited, and nothing
/// in the project repo is written.
#[test]
fn pull_update_remote_and_cherry_pick_hold_a_moved_and_edited_project_manifest() {
    let verbs: [&[&str]; 3] = [&["pull"], &["update", "--remote"], &["cherry-pick", "HEAD"]];
    for verb in verbs {
        let f = fixture();
        let moved = f.move_project_manifest();
        let project = f.ww_project();
        let manifest = project.join("rwv.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        std::fs::write(&manifest, format!("# mine\n{text}")).unwrap();
        let before = std::fs::read_to_string(&manifest).unwrap();

        let out = common::cli::run(verb, &f.ww);

        let stderr = common::cli::refused(&out, State::EditsMovedAndEdited);
        assert!(
            listing_under(&stderr, "edits moved and edited").contains(&"rwv.toml".to_owned()),
            "{verb:?}:\n{stderr}"
        );
        assert_eq!(
            common::git_in(&project, &["rev-parse", "HEAD"]),
            moved,
            "{verb:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&manifest).unwrap(),
            before,
            "{verb:?}"
        );
    }
}

/// The printed merge leaves `rwv.toml` conflicted, the edit here and the
/// move's both at its end: the next verb names it `unresolved` with its
/// choice, before reading the manifest. The jj engine merges the two by meaning,
/// which `both_notes_stand_in_a_project_manifest_edited_while_its_branch_moved`
/// holds.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_project_manifest_left_conflicted_by_the_merge_is_unresolved() {
    let f = fixture();
    f.move_project_manifest();
    let project = f.ww_project();
    let manifest = project.join("rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, format!("{text}# seat note\n")).unwrap();
    let out = common::cli::run(&merge(&f.ww_project()), &f.ww);
    let said = common::cli::describe(&out);
    assert!(said.contains("rwv.toml did not merge"), "{said}");

    let out = common::cli::run(&["lock"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsUnresolved);
    assert!(
        listing_under(&stderr, "edits unresolved").contains(&"rwv.toml".to_owned()),
        "{stderr}"
    );
    assert!(!stderr.contains("failed to parse"), "{stderr}");
}

/// The edit here and the move's each add a comment at the end of `rwv.toml`,
/// where a merge of its text stops.
#[cfg(feature = "jj-engine")]
#[test]
fn both_notes_stand_in_a_project_manifest_edited_while_its_branch_moved() {
    let f = fixture();
    f.move_project_manifest();
    let project = f.ww_project();
    let manifest = project.join("rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    let edited = format!("{text}# seat note\n");
    std::fs::write(&manifest, &edited).unwrap();

    let out = common::cli::run(&merge(&project), &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("the edits were carried onto"), "{said}");
    assert_eq!(
        read(&manifest),
        Some(format!("{text}{MOVED_NOTE}# seat note\n")),
        "{said}"
    );
    assert_eq!(
        committed_manifest(&project),
        format!("{text}{MOVED_NOTE}").trim(),
        "{said}"
    );
    let kept = format!("refs/rwv/backup/{}:rwv.toml", carry_backup_named(&said));
    assert_eq!(common::git_in(&project, &["show", &kept]), edited.trim());

    let out = common::cli::run(&["lock"], &f.ww);

    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(read(&manifest).unwrap().contains("# seat note"));
}

/// A merge of the operator's own stopped on a conflict in `rwv.toml`: the
/// verb names the operation in progress, not the conflict alone.
#[test]
fn a_project_repo_stopped_in_a_merge_is_named_mid_operation() {
    let f = fixture();
    let project = f.ww_project();
    let manifest = project.join("rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    common::git_in(&project, &["branch", "side"]);
    std::fs::write(&manifest, format!("{text}# mine\n")).unwrap();
    common::git_in(&project, &["commit", "-q", "-am", "mine"]);
    common::git_in(&project, &["checkout", "-q", "side"]);
    std::fs::write(&manifest, format!("{text}# side\n")).unwrap();
    common::git_in(&project, &["commit", "-q", "-am", "side"]);
    common::git_in(&project, &["checkout", "-q", "ww/project"]);
    let merged = common::git()
        .args(["merge", "side"])
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(!merged.status.success());

    let out = common::cli::run(&["lock", "--commit"], &f.ww);

    common::cli::refused(&out, State::EditsCommitMidOperation);
}

/// A project repo a merge of its edits left set back is named `set back`
/// alone by `rwv status`, `rwv cherry-pick` and `rwv switch`: no judgment
/// calls it detached or offers committing its manifest beside that line.
#[test]
fn a_set_back_project_repo_is_named_set_back_alone() {
    let f = fixture();
    f.move_project_manifest();
    let project = f.ww_project();
    let manifest = project.join("rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, format!("# mine\n{text}")).unwrap();
    let out = common::cli::run(&merge(&f.ww_project()), &f.ww);
    let backup = carry_backup_named(&common::cli::describe(&out));
    let out = common::cli::run(
        &[
            "restore-point",
            "restore",
            "projects/app",
            &backup,
            "--whole",
        ],
        &f.ww,
    );
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(!on_branch(&project));
    let head = common::git_in(&project, &["rev-parse", "HEAD"]);

    for verb in [
        &["status"][..],
        &["cherry-pick", "HEAD"],
        &["switch", "ww/project"],
        &["doctor"],
    ] {
        let out = common::cli::run(verb, &f.ww);

        let said = common::cli::describe(&out);
        assert!(
            said.contains("projects/app: edits set back"),
            "{verb:?}:\n{said}"
        );
        assert!(
            !said.contains("project detached") && !said.contains("project-detached"),
            "{verb:?}:\n{said}"
        );
        assert!(!said.contains("uncommitted"), "{verb:?}:\n{said}");
        assert_eq!(common::git_in(&project, &["rev-parse", "HEAD"]), head);
    }
}

/// Each run of every leaf of rwv's command tree the sweep below makes, as the
/// words after `rwv`; `<other>` is a repository no weave holds, `<primary>`
/// the primary's root.
const SWEPT: &[(&str, &[&[&str]])] = &[
    (
        "activate",
        &[&["activate", PROJECT], &["activate", PROJECT, "--update"]],
    ),
    ("materialize", &[&["materialize"]]),
    ("prime", &[&["prime"]]),
    ("resolve", &[&["resolve"]]),
    ("clone", &[&["clone", "<other>"]]),
    ("init", &[&["init", "fresh", "--history", "linear"]]),
    ("member add", &[&["member", "add", "<other>"]]),
    ("member remove", &[&["member", "remove", LIB]]),
    (
        "member move",
        &[&["member", "move", LIB, "--to", "<other>"]],
    ),
    (
        "integration set-enabled",
        &[&["integration", "set-enabled", "gita", "true"]],
    ),
    (
        "integration swap",
        &[&["integration", "swap", "npm-workspaces", "pnpm-workspaces"]],
    ),
    (
        "integration set",
        &[&["integration", "set", "static-files", "files", "[]"]],
    ),
    ("member set-role", &[&["member", "set-role", LIB, "fork"]]),
    ("member pin", &[&["member", "pin", LIB, "HEAD"]]),
    (
        "member set-branch",
        &[&["member", "set-branch", LIB, "main"]],
    ),
    ("member set-url", &[&["member", "set-url", LIB, "<other>"]]),
    ("member place", &[&["member", "place", LIB]]),
    ("member split-branch", &[&["member", "split-branch", LIB]]),
    (
        "member set-recurse-submodules",
        &[&["member", "set-recurse-submodules", LIB, "true"]],
    ),
    ("branch list", &[&["branch", "list"]]),
    ("branch set-mode", &[&["branch", "set-mode", "declared"]]),
    ("branch set-history", &[&["branch", "set-history", "merge"]]),
    ("branch rename", &[&["branch", "rename", "nb"]]),
    ("branch create", &[&["branch", "create", "nb"]]),
    ("branch delete", &[&["branch", "delete", "main"]]),
    (
        "switch",
        &[&["switch", "main"], &["switch", "--detach", "HEAD"]],
    ),
    ("workweave create", &[&["workweave", "create", "w2"]]),
    ("workweave delete", &[&["workweave", "delete", "ww"]]),
    ("workweave list", &[&["workweave", "list"]]),
    (
        "workweave set-default-create-basedir",
        &[&["workweave", "set-default-create-basedir", "elsewhere"]],
    ),
    (
        "workweave set-link",
        &[&["workweave", "set-link", ".env.local"]],
    ),
    (
        "workweave set-copy",
        &[&["workweave", "set-copy", ".cache/seed"]],
    ),
    (
        "workweave set-disposable",
        &[&["workweave", "set-disposable", "notes"]],
    ),
    (
        "doctor",
        &[
            &["doctor"],
            &["doctor", "--fix"],
            &["doctor", "--fix", "--release-unreachable-claims", "x"],
        ],
    ),
    (
        "lock",
        &[&["lock"], &["lock", "--commit"], &["lock", "--dirty"]],
    ),
    ("status", &[&["status"]]),
    ("log", &[&["log"]]),
    ("abort", &[&["abort"]]),
    (
        "undo",
        &[&["undo"], &["undo", "--dry-run"], &["undo", "--list"]],
    ),
    ("restore-point list", &[&["restore-point", "list"]]),
    (
        "restore-point drop",
        &[&["restore-point", "drop", LIB, "--all"]],
    ),
    ("restore-point prune", &[&["restore-point", "prune"]]),
    (
        "restore-point show",
        &[&["restore-point", "show", LIB, "main/none"]],
    ),
    (
        "restore-point restore",
        &[
            &["restore-point", "restore", LIB, "main/none"],
            &["restore-point", "restore", LIB, "main/none", "--whole"],
        ],
    ),
    ("sync", &[&["sync"]]),
    ("land", &[&["land"]]),
    ("cherry-pick", &[&["cherry-pick", "HEAD"]]),
    ("adopt", &[&["adopt", "/nowhere/projects/web"]]),
    (
        "leave",
        &[
            &["leave", LIB],
            &["-C", "<primary>", "leave", LIB],
            &["-C", "<primary>", "leave", "--all"],
        ],
    ),
    ("fetch", &[&["fetch"]]),
    ("pull", &[&["pull"]]),
    (
        "update",
        &[
            &["update"],
            &["update", "--remote"],
            &["update", "--remote", "--commit"],
        ],
    ),
    ("push", &[&["push"], &["push", "--dry-run"]]),
    ("completions", &[&["completions", "bash"]]),
    ("explain", &[&["explain", "edits"]]),
    ("setup claude", &[&["setup", "claude"]]),
];

/// Every leaf of rwv's command tree, hidden ones included, as the words that
/// name it.
fn leaf_verbs() -> Vec<String> {
    use clap::CommandFactory;
    fn walk(cmd: &clap::Command, prefix: &str, out: &mut Vec<String>) {
        let subs: Vec<&clap::Command> = cmd
            .get_subcommands()
            .filter(|sub| sub.get_name() != "help")
            .collect();
        if subs.is_empty() && !prefix.is_empty() {
            out.push(prefix.to_owned());
        }
        for sub in subs {
            let name = match prefix {
                "" => sub.get_name().to_owned(),
                _ => format!("{prefix} {}", sub.get_name()),
            };
            walk(sub, &name, out);
        }
    }
    let mut out = Vec::new();
    walk(&repoweave::cli::Cli::command(), "", &mut out);
    out
}

/// Which checkout of the workweave the sweep moves the branch of.
#[derive(Debug, Clone, Copy)]
enum Swept {
    Project,
    Member,
}

/// What a run left in `checkout`, whose branch moved to `moved` adding
/// `witness`, that reads the move's reverse as the checkout's own: a commit
/// containing the move whose tree lacks the witness, or the checkout's
/// record naming HEAD as where it stands while what it holds still differs
/// from HEAD.
fn reverse_taken(checkout: &Path, moved: &str, witness: &str) -> Option<String> {
    let head = common::git_in(checkout, &["rev-parse", "HEAD"]);
    let contains = common::git()
        .args(["merge-base", "--is-ancestor", moved, &head])
        .current_dir(checkout)
        .status()
        .unwrap()
        .success();
    if contains && common::git_in(checkout, &["ls-tree", "--name-only", "HEAD", witness]).is_empty()
    {
        return Some(format!("HEAD {head} records the move's reverse"));
    }
    let newest = common::git_in(checkout, &["log", "-g", "-n1", "--format=%H", "HEAD"]);
    let standing = common::git_in(
        checkout,
        &[
            "status",
            "--porcelain",
            "--untracked-files=no",
            "--",
            ".",
            ":!rwv.lock",
        ],
    );
    (newest == head && !standing.is_empty())
        .then(|| format!("its record says it stands at HEAD {head}, beside:\n{standing}"))
}

/// Every leaf verb, run over a workweave whose project branch, or whose
/// member's branch, was moved forward under it: none commits the move's
/// reverse, and none leaves the checkout reading as standing at HEAD while it
/// still holds the old tip's content. A verb that moves, renames or switches a
/// branch, or commits, settles the drift first or refuses with nothing
/// changed. The population is the command tree itself, so a new verb fails
/// here until it is given its runs above.
/// Where `rwv member place` put a checkout it moved off `checkout`, read from
/// the line it prints; `None` where the checkout still stands.
fn placed_at(weave: &Path, checkout: &Path, out: &std::process::Output) -> Option<PathBuf> {
    if checkout.exists() {
        return None;
    }
    let said = String::from_utf8_lossy(&out.stderr);
    let to = said
        .lines()
        .find_map(|line| line.strip_prefix("rwv member place: "))?
        .split_once(" -> ")?
        .1;
    Some(weave.join(to))
}

fn sweep(swept: Swept) {
    let leaves = leaf_verbs();
    assert!(leaves.contains(&"branch rename".to_owned()), "{leaves:?}");
    let unlisted: Vec<&String> = leaves
        .iter()
        .filter(|leaf| !SWEPT.iter().any(|(name, _)| name == leaf))
        .collect();
    assert!(
        unlisted.is_empty(),
        "give these verbs their runs in SWEPT: {unlisted:?}"
    );
    let mut taken = Vec::new();
    for (_, runs) in SWEPT {
        for args in *runs {
            let f = fixture();
            let other = f.scratch.join("other");
            init_repo(&other);
            commit_file(&other, "o.txt", "o\n", "o");
            let other_url = common::file_url(&other);
            let (checkout, moved, witness) = match swept {
                Swept::Project => (f.ww_project(), f.move_project_manifest(), "NOTES.md"),
                Swept::Member => (
                    f.ww_lib.clone(),
                    f.move_with("ww/project", |elsewhere| {
                        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
                        std::fs::write(elsewhere.join("witness.txt"), "w\n").unwrap();
                    }),
                    "witness.txt",
                ),
            };
            let args: Vec<&str> = args
                .iter()
                .map(|a| match *a {
                    "<other>" => other_url.as_str(),
                    "<primary>" => f.primary.to_str().unwrap(),
                    a => a,
                })
                .collect();
            let home = f.scratch.join("home");
            std::fs::create_dir_all(&home).unwrap();

            let out = common::rwv()
                .args(&args)
                .current_dir(&f.ww)
                .env("HOME", &home)
                .output()
                .unwrap();

            let checkout = placed_at(&f.ww, &checkout, &out).unwrap_or(checkout);
            if let Some(why) = reverse_taken(&checkout, &moved, witness) {
                taken.push(format!("{args:?}: {why}\n{}", common::cli::describe(&out)));
            }
        }
    }
    assert!(taken.is_empty(), "{}", taken.join("\n\n"));
}

#[test]
fn no_verb_takes_the_reverse_of_a_project_branch_move() {
    sweep(Swept::Project);
}

#[test]
fn no_verb_takes_the_reverse_of_a_member_branch_move() {
    sweep(Swept::Member);
}

const RENAME: [&str; 3] = ["branch", "rename", "nb"];
const CREATE: [&str; 3] = ["branch", "create", "nb"];

/// Whether `repo` has a local branch `nb`.
fn has_nb(repo: &Path) -> bool {
    !common::git_in(repo, &["branch", "--list", "nb"]).is_empty()
}

/// `rwv branch rename` and `rwv branch create` over a member whose branch
/// moved under it: the drift is refreshed before any branch is renamed or
/// switched, and with it gone the member holds nothing back: a rename leaves
/// the checkout at the moved tip, and a create leaves that tip on the branch
/// it switches the member from.
#[test]
fn renaming_or_creating_a_branch_refreshes_a_member_left_behind_first() {
    for verb in [RENAME, CREATE] {
        let f = fixture();
        let moved = f.move_with("ww/project", |elsewhere| {
            std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        });

        let out = common::cli::run(&verb, &f.ww);

        let said = common::cli::describe(&out);
        assert!(out.status.success(), "{verb:?}:\n{said}");
        assert!(said.contains("refreshed drift"), "{verb:?}:\n{said}");
        assert_eq!(
            common::git_in(&f.ww_lib, &["status", "--porcelain"]),
            "",
            "{verb:?}:\n{said}"
        );
        if verb == CREATE {
            assert_eq!(
                common::git_in(&f.ww_lib, &["rev-parse", "ww/project"]),
                moved
            );
            continue;
        }
        assert_eq!(common::git_in(&f.ww_lib, &["rev-parse", "HEAD"]), moved);
        assert_eq!(
            read(&f.ww_lib.join("notes.txt")).as_deref(),
            Some("three\n")
        );
    }
}

/// The member states a refresh cannot finish refuse `rwv branch rename` and
/// `rwv branch create` with no branch renamed or created anywhere: files both
/// the move and an edit changed, a checkout whose record of where it stood is
/// gone, and one a merge of its edits left set back.
#[test]
fn renaming_or_creating_a_branch_refuses_a_member_held_by_its_drift() {
    for verb in [RENAME, CREATE] {
        let f = fixture();
        f.move_with("ww/project", |elsewhere| {
            std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        });
        std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();
        let out = common::cli::run(&verb, &f.ww);
        common::cli::refused(&out, State::EditsMovedAndEdited);
        assert!(!has_nb(&f.ww_lib) && !has_nb(&f.ww_project()), "{verb:?}");
        assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("mine\n"));

        let f = fixture_without_entry(NoEntry::ExpiredByHand);
        move_notes(&f);
        let out = common::cli::run(&verb, &f.ww);
        common::cli::refused(&out, State::EditsDriftLeftInPlace);
        assert!(!has_nb(&f.ww_lib) && !has_nb(&f.ww_project()), "{verb:?}");

        let f = fixture();
        f.move_with("ww/project", |elsewhere| {
            std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        });
        std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();
        walk_away_from_a_carry(&f);
        assert!(!on_branch(&f.ww_lib));
        let out = common::cli::run(&verb, &f.ww);
        common::cli::refused(&out, State::EditsSetBack);
        assert!(!has_nb(&f.ww_lib) && !has_nb(&f.ww_project()), "{verb:?}");
    }
}

/// `rwv branch rename` and `rwv branch create` over a project branch moved
/// under the workweave: the drift is refreshed before the branch is renamed
/// or switched, and the next `rwv lock --commit` keeps the move's lines.
/// Where `rwv.toml` was edited too, both refuse as moved and edited.
#[test]
fn renaming_or_creating_a_branch_settles_the_project_repo_first() {
    for verb in [RENAME, CREATE] {
        let f = fixture();
        f.move_project_manifest();
        let project = f.ww_project();

        let out = common::cli::run(&verb, &f.ww);

        let said = common::cli::describe(&out);
        assert!(out.status.success(), "{verb:?}:\n{said}");
        assert!(said.contains("refreshed drift"), "{verb:?}:\n{said}");
        assert_eq!(
            common::git_in(&project, &["symbolic-ref", "--short", "HEAD"]),
            "nb"
        );
        let out = common::cli::run(&["lock", "--commit"], &f.ww);
        let said = common::cli::describe(&out);
        assert!(
            committed_manifest(&project).contains(MOVED_NOTE.trim()),
            "{verb:?}:\n{said}"
        );

        let f = fixture();
        f.move_project_manifest();
        let project = f.ww_project();
        let manifest = project.join("rwv.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        std::fs::write(&manifest, format!("# mine\n{text}")).unwrap();
        let out = common::cli::run(&verb, &f.ww);
        common::cli::refused(&out, State::EditsMovedAndEdited);
        assert!(!has_nb(&project), "{verb:?}");
    }
}

// ---------------------------------------------------------------------------
// A refresh stopped between its writes
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn set_writable(dir: &Path, writable: bool) {
    use std::os::unix::fs::PermissionsExt;
    let mode = if writable { 0o755 } else { 0o555 };
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// A refresh git declines part way through its file write, then a hand
/// refresh and a staged deletion and revert: the checkout took the move in a
/// way its history does not show, and the two files hold the old tip again,
/// which no reading tells from drift a refresh never wrote. They are kept as
/// they stand, held with the stash alone and no commit.
#[cfg(unix)]
#[test]
fn staged_returns_after_a_declined_refresh_and_a_hand_refresh_are_held() {
    let f = fixture();
    std::fs::create_dir_all(f.ww_lib.join("ro")).unwrap();
    commit_file(&f.ww_lib, "ro/x.txt", "x\n", "ro");
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("ro/x.txt"), "x2\n").unwrap();
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::write(elsewhere.join("new.txt"), "new\n").unwrap();
    });
    set_writable(&f.ww_lib.join("ro"), false);
    let out = common::cli::run(&["lock"], &f.ww);
    set_writable(&f.ww_lib.join("ro"), true);
    common::cli::refused(&out, State::EditsDriftLeftInPlace);
    common::git_in(&f.ww_lib, &["checkout", "HEAD", "--", "."]);
    assert_eq!(common::git_in(&f.ww_lib, &["status", "--porcelain"]), "");
    common::git_in(&f.ww_lib, &["rm", "-q", "new.txt"]);
    common::git_in(&f.ww_lib, &["checkout", "HEAD~1", "--", "notes.txt"]);
    let kept = ["new.txt", "notes.txt"];
    let before = path_state(&f.ww_lib, &kept);

    let out = common::cli::run(&["lock"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsDriftLeftInPlace);
    assert!(stderr.contains("new.txt, notes.txt"), "{stderr}");
    assert!(!stderr.contains("refreshed"), "{stderr}");
    assert!(!stderr.contains(" commit\n"), "{stderr}");
    assert_eq!(path_state(&f.ww_lib, &kept), before, "{stderr}");
}

/// A refresh git declines part way through its file write, then a hand
/// `git add` of one file it wrote: the file it never wrote still holds the
/// old tip, which no reading tells from a return to it once part of the move
/// is taken by hand. It is held with the stash alone, never offered a
/// commit, and the printed stash leaves the checkout at HEAD. The jj engine
/// leaves no refresh half written, which
/// `a_file_write_declined_part_way_is_finished_by_the_printed_choice` holds.
#[cfg(all(unix, not(feature = "jj-engine")))]
#[test]
fn a_file_a_declined_refresh_never_wrote_is_held_after_a_hand_add() {
    let f = fixture();
    std::fs::create_dir_all(f.ww_lib.join("ro")).unwrap();
    commit_file(&f.ww_lib, "ro/x.txt", "x\n", "ro");
    commit_file(&f.ww_lib, "zz.txt", "z\n", "zz");
    let moved = f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::write(elsewhere.join("ro/x.txt"), "x2\n").unwrap();
        std::fs::write(elsewhere.join("zz.txt"), "z2\n").unwrap();
    });
    set_writable(&f.ww_lib.join("ro"), false);
    let out = common::cli::run(&["lock"], &f.ww);
    set_writable(&f.ww_lib.join("ro"), true);
    common::cli::refused(&out, State::EditsDriftLeftInPlace);
    assert_eq!(read(&f.ww_lib.join("ro/x.txt")).as_deref(), Some("x\n"));
    common::git_in(&f.ww_lib, &["add", "notes.txt"]);

    let out = common::cli::run(&["lock"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsDriftLeftInPlace);
    assert!(stderr.contains("ro/x.txt"), "{stderr}");
    assert!(!stderr.contains(" commit\n"), "{stderr}");
    assert_eq!(read(&f.ww_lib.join("ro/x.txt")).as_deref(), Some("x\n"));
    run_every_choice(&stderr, &f.ww);
    assert_eq!(common::git_in(&f.ww_lib, &["rev-parse", "HEAD"]), moved);
    assert_eq!(common::git_in(&f.ww_lib, &["status", "--porcelain"]), "");
    let out = common::cli::run(&["lock"], &f.ww);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
}

/// A refresh killed once its files are written, then a second move of the
/// branch before any verb: nothing of the first move is ever offered as a
/// commit. A path only the first move changed reads as drift in the index
/// alone; one both moves changed holds the first move's content, which no
/// reading tells from an edit, so it is held as moved and edited, and the
/// printed merge, the first move's change being part of the second tip,
/// brings the checkout to that tip.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_refresh_killed_between_its_writes_then_a_second_move_offers_no_commit() {
    let f = fixture();
    commit_file(&f.ww_lib, "u.txt", "a\nm\nm\nm\nb\n", "u");
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::write(elsewhere.join("u.txt"), "a2\nm\nm\nm\nb\n").unwrap();
    });
    drop(held_landing(&f, "bringup-files"));
    assert_eq!(
        read(&f.ww_lib.join("u.txt")).as_deref(),
        Some("a2\nm\nm\nm\nb\n")
    );
    let second = f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("u.txt"), "a2\nm\nm\nm\nb2\n").unwrap();
    });
    std::fs::write(f.ww_lib.join("new.txt"), "fresh\n").unwrap();
    common::git_in(&f.ww_lib, &["add", "-N", "new.txt"]);
    let left = |repo: &Path| {
        format!(
            "{}\n{}\nu.txt: {:?}\nnotes.txt: {:?}\nnew.txt: {:?}",
            common::git_in(
                repo,
                &["ls-files", "-s", "--", "u.txt", "notes.txt", "new.txt"]
            ),
            common::git_in(repo, &["diff", "--name-only", "--diff-filter=A"]),
            read(&repo.join("u.txt")),
            read(&repo.join("notes.txt")),
            read(&repo.join("new.txt")),
        )
    };
    let interrupted = left(&f.ww_lib);

    let out = common::cli::run(&["doctor", "--fix"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsMovedAndEdited);
    assert_eq!(
        listing_under(&stderr, "edits moved and edited"),
        vec!["u.txt".to_owned()],
        "{stderr}"
    );
    assert!(!common::cli::prose(&stderr).contains("commit"), "{stderr}");
    let out = run_printed(&stderr, "merge-edited-drift", &f.ww);
    let said = common::cli::describe(&out);
    let abandoned = said
        .lines()
        .find(|l| l.contains("can no longer finish"))
        .unwrap_or_else(|| panic!("the abandonment is not printed:\n{said}"));
    assert!(
        common::names_path(
            abandoned,
            &repoweave::path_spelling::native_relative("github/acme/lib")
        ) && abandoned.contains("so it is abandoned"),
        "{abandoned}"
    );
    let backup = abandoned
        .split("kept as restore point ")
        .nth(1)
        .unwrap_or_else(|| panic!("no restore point named: {abandoned}"))
        .trim()
        .to_owned();
    assert_eq!(common::git_in(&f.ww_lib, &["rev-parse", "HEAD"]), second);
    assert_eq!(
        common::git_in(&f.ww_lib, &["status", "--porcelain"]),
        "A new.txt",
        "{said}"
    );
    common::git_in(&f.ww_lib, &["add", "-A"]);
    common::git_in(&f.ww_lib, &["commit", "-q", "-m", "fresh"]);
    without_the_killed_landing(&f);
    let out = common::cli::run(&["lock"], &f.ww);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let out = common::cli::run(
        &[
            "restore-point",
            "restore",
            "github/acme/lib",
            &backup,
            "--whole",
        ],
        &f.ww,
    );
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(left(&f.ww_lib), interrupted);
}

/// A refresh killed once its files are written, then a second move that
/// puts a file back to the content it had before the first: the killed
/// refresh can no longer be finished, since its branch is neither where it
/// started nor where it was bringing the checkout, so the next verb writes
/// nothing there and every version stands: the first move's content the
/// file holds, and the second move's other files as they were left.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_file_the_second_move_puts_back_after_a_killed_refresh_is_left_as_it_stands() {
    let f = fixture();
    commit_file(&f.ww_lib, "z.txt", "z\n", "z");
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::write(elsewhere.join("z.txt"), "z2\n").unwrap();
    });
    drop(held_landing(&f, "bringup-files"));
    assert_eq!(read(&f.ww_lib.join("z.txt")).as_deref(), Some("z2\n"));
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("z.txt"), "z\n").unwrap();
    });

    without_the_killed_landing(&f);
    let out = common::cli::run(&["lock"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsDriftLeftInPlace);
    assert!(!stderr.contains("refreshed drift"), "{stderr}");
    assert_eq!(read(&f.ww_lib.join("z.txt")).as_deref(), Some("z2\n"));
    assert_eq!(
        read(&f.ww_lib.join("notes.txt")).as_deref(),
        Some("three\n")
    );
}

/// The same unfinishable refresh, ended by `--abandon-interrupted`: the
/// checkout is left as it stands and kept as a restore point, the next reading takes
/// it from there, and every version stands: the file the second move put back
/// reads as an edit holding the first move's content, and the rest is
/// refreshed.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn an_unfinishable_refresh_is_ended_by_abandon_interrupted_with_no_version_lost() {
    let f = fixture();
    commit_file(&f.ww_lib, "z.txt", "z\n", "z");
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::write(elsewhere.join("z.txt"), "z2\n").unwrap();
    });
    drop(held_landing(&f, "bringup-files"));
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("z.txt"), "z\n").unwrap();
    });
    without_the_killed_landing(&f);
    let refused = common::cli::run(&["lock"], &f.ww);
    let stderr = common::cli::refused(&refused, State::EditsDriftLeftInPlace);
    assert!(stderr.contains("--abandon-interrupted"), "{stderr}");

    let out = common::cli::run(&["doctor", "--fix", "--abandon-interrupted"], &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("abandoned"), "{said}");
    assert!(said.contains("kept as restore point"), "{said}");
    assert_eq!(read(&f.ww_lib.join("z.txt")).as_deref(), Some("z2\n"));
    assert_eq!(
        read(&f.ww_lib.join("notes.txt")).as_deref(),
        Some("three\n")
    );
    assert_eq!(
        common::git_in(&f.ww_lib, &["status", "--porcelain"]),
        "M z.txt",
        "{said}"
    );
    let out = common::cli::run(&["lock"], &f.ww);
    let stderr = common::cli::refused(&out, State::EditsDirty);
    assert_eq!(edits_listing(&stderr), vec!["z.txt".to_owned()], "{stderr}");
}

// ---------------------------------------------------------------------------
// The set-aside stash: whose it is, what it holds, and its take-back lines
// ---------------------------------------------------------------------------

fn set_aside(checkout: &Path) -> [&'static str; 4] {
    [
        "doctor",
        "--fix",
        "--set-aside-edited-drift",
        leaked(checkout),
    ]
}

/// The set-aside restore points `repo` holds, each as its name and the id it
/// keeps.
fn set_asides(repo: &Path) -> Vec<(String, String)> {
    common::git_in(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname:strip=3) %(objectname)",
            "refs/rwv/backup/",
        ],
    )
    .lines()
    .filter(|l| l.contains("/set-aside-"))
    .filter_map(|l| l.split_once(' '))
    .map(|(n, id)| (n.to_owned(), id.to_owned()))
    .collect()
}

fn names_none_of(said: &str, others: &[(String, String)]) {
    for (name, id) in others {
        assert!(!said.contains(name.as_str()), "{said}");
        assert!(!said.contains(&id[..12]), "{said}");
    }
}

fn stashes(repo: &Path) -> Vec<String> {
    common::git_in(repo, &["stash", "list", "--format=%H"])
        .lines()
        .map(str::to_owned)
        .collect()
}

/// The seat and the primary stand at one tip on different branches. A
/// set-aside finished in the seat leaves a restore point based on that tip; the
/// primary, carried and then set back over the same tip by walking away,
/// names that restore point in neither report.
#[test]
fn a_set_back_checkout_never_names_another_workspaces_set_aside() {
    let f = fixture();
    common::git_in(&f.ww_lib, &["reset", "-q", "--hard", "HEAD~1"]);
    let fork = common::git_in(&f.ww_lib, &["rev-parse", "HEAD"]);
    assert_eq!(common::git_in(&f.primary_lib, &["rev-parse", "HEAD"]), fork);
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    std::fs::write(f.ww_lib.join("notes.txt"), "seat's\n").unwrap();
    let out = common::cli::run(&set_aside(&f.ww_lib), &f.ww);
    let seats = set_asides(&f.ww_lib);
    assert_eq!(seats.len(), 1, "{}", common::cli::describe(&out));

    f.move_from_elsewhere("main", "notes.txt", "main moved\n");
    std::fs::write(f.primary_lib.join("notes.txt"), "primary's\n").unwrap();
    let out = common::cli::run(&merge(&f.primary_lib), &f.primary);
    let said = common::cli::describe(&out);
    names_none_of(&said, &seats);
    let backup = carry_backup_named(&said);
    let out = common::cli::run(
        &["restore-point", "restore", LIB, &backup, "--whole"],
        &f.primary,
    );
    assert!(out.status.success(), "{}", common::cli::describe(&out));

    let out = common::cli::run(&["lock"], &f.primary);
    let said = common::cli::describe(&out);
    common::cli::refused(&out, State::EditsSetBack);
    names_none_of(&said, &seats);
}

/// The seat and the primary stand at one tip on different branches, and a
/// set-aside finished in the seat leaves a restore point based on that tip. A carry
/// in the primary that conflicts names no restore point the seat made, and no stash.
#[test]
fn a_conflicted_merge_never_names_another_workspaces_set_aside() {
    let f = fixture();
    common::git_in(&f.ww_lib, &["reset", "-q", "--hard", "HEAD~1"]);
    let fork = common::git_in(&f.ww_lib, &["rev-parse", "HEAD"]);
    assert_eq!(common::git_in(&f.primary_lib, &["rev-parse", "HEAD"]), fork);
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    std::fs::write(f.ww_lib.join("notes.txt"), "seat's\n").unwrap();
    common::cli::run(&set_aside(&f.ww_lib), &f.ww);
    let seats = set_asides(&f.ww_lib);
    assert_eq!(seats.len(), 1);
    f.move_from_elsewhere("main", "notes.txt", "main moved\n");
    std::fs::write(f.primary_lib.join("notes.txt"), "primary's\n").unwrap();

    let out = common::cli::run(&merge(&f.primary_lib), &f.primary);

    let said = common::cli::describe(&out);
    assert!(said.contains("notes.txt did not merge"), "{said}");
    names_none_of(&said, &seats);
    assert!(!said.contains("stash"), "{said}");
}

/// Another workspace stashes while a carry here writes: the stash it made is
/// never named, since a carry keeps nothing in the stash.
#[test]
fn a_stash_another_workspace_makes_during_the_carry_is_never_named() {
    let f = fixture();
    std::fs::write(f.ww_lib.join("README.md"), "the seat's own\n").unwrap();
    f.move_from_elsewhere("main", "notes.txt", "main moved\n");
    std::fs::write(f.primary_lib.join("notes.txt"), "primary's\n").unwrap();
    let held = held_at(&f, &f.primary, &merge(&f.primary_lib), "carry-writing");
    common::git_in(&f.ww_lib, &["stash", "push", "-q", "-m", "elsewhere"]);

    let out = held.release();

    let said = common::cli::describe(&out);
    assert!(said.contains("notes.txt did not merge"), "{said}");
    let elsewhere = common::git_in(&f.ww_lib, &["rev-parse", "refs/stash"]);
    assert!(!said.contains(&elsewhere[..12]), "{said}");
    assert!(!said.contains("stash"), "{said}");
}

/// A finished set-aside's restore point, kept, and a later carry in the same
/// workspace walked away from, set back over a newer tip of the same branch:
/// neither report names the set-aside, made against another tip.
#[test]
fn a_set_back_checkout_never_names_a_set_aside_made_against_another_tip() {
    let f = fixture();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    std::fs::write(f.ww_lib.join("notes.txt"), "first\n").unwrap();
    common::cli::run(&set_aside(&f.ww_lib), &f.ww);
    let first = set_asides(&f.ww_lib);
    assert_eq!(first.len(), 1);
    f.move_from_elsewhere("ww/project", "notes.txt", "four\n");
    std::fs::write(f.ww_lib.join("notes.txt"), "second\n").unwrap();
    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);
    let said = common::cli::describe(&out);
    names_none_of(&said, &first);
    let backup = carry_backup_named(&said);
    let out = common::cli::run(
        &["restore-point", "restore", LIB, &backup, "--whole"],
        &f.ww,
    );
    assert!(out.status.success(), "{}", common::cli::describe(&out));

    let out = common::cli::run(&["lock"], &f.ww);

    let said = common::cli::describe(&out);
    common::cli::refused(&out, State::EditsSetBack);
    names_none_of(&said, &first);
}

/// The set-aside takes the listed files out alone: an edit to a file the
/// move did not change stays in the working tree, and the whole-state restore point
/// holds the listed file's edit.
#[test]
fn a_set_aside_keeps_an_unrelated_edit_in_place() {
    let f = fixture();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();
    std::fs::write(f.ww_lib.join("README.md"), "unrelated\n").unwrap();

    let out = common::cli::run(&set_aside(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("set aside as"), "{said}");
    assert_eq!(
        read(&f.ww_lib.join("README.md")).as_deref(),
        Some("unrelated\n"),
        "{said}"
    );
    let backup = set_aside_backup(&said);
    assert_eq!(
        common::git_in(&f.ww_lib, &["show", &format!("{backup}:notes.txt")]),
        "mine",
        "{said}"
    );
    assert_eq!(
        read(&f.ww_lib.join("notes.txt")).as_deref(),
        Some("three\n")
    );
}

/// A set-back checkout's edits set aside onto its branch's tip: the
/// set-aside is a restore point, its take-back line is `rwv restore-point restore
/// --merge`, and run as printed it brings the edit back over the moved tip.
#[test]
fn a_set_aside_from_a_set_back_prints_the_line_that_takes_it_back() {
    let f = fixture();
    commit_file(&f.ww_lib, "u.txt", "a\nm\nm\nm\nb\nm\nm\nm\nc\n", "u");
    f.move_from_elsewhere("ww/project", "u.txt", "A\nm\nm\nm\nb\nm\nm\nm\nc\n");
    std::fs::write(f.ww_lib.join("u.txt"), "a\nm\nm\nm\nb\nm\nm\nm\nc2\n").unwrap();
    walk_away_from_a_carry(&f);
    assert!(!on_branch(&f.ww_lib));

    let out = common::cli::run(&set_aside(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert_eq!(
        common::git_in(&f.ww_lib, &["symbolic-ref", "--short", "HEAD"]),
        "ww/project",
        "{said}"
    );
    let kept = set_asides(&f.ww_lib);
    assert_eq!(kept.len(), 1, "{said}");
    assert!(!said.contains("stash"), "{said}");
    let line = format!("rwv restore-point restore {LIB} {} --merge", kept[0].0);
    assert!(said.contains(&line), "{said}");
    let out = run_printed(&said, &line, &f.ww);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(
        read(&f.ww_lib.join("u.txt")).as_deref(),
        Some("A\nm\nm\nm\nb\nm\nm\nm\nc2\n")
    );
}

/// An entry only intended for adding beside a staged change and a conflict:
/// the carry takes the staged change with it, the entry stays intended for
/// adding with its file as it was, and no report line names it.
#[test]
fn an_intent_to_add_entry_beside_a_staged_change_is_carried_and_named_by_no_line() {
    let f = fixture();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();
    std::fs::write(f.ww_lib.join("README.md"), "staged\n").unwrap();
    common::git_in(&f.ww_lib, &["add", "README.md"]);
    std::fs::write(f.ww_lib.join("newf.txt"), "new work\n").unwrap();
    common::git_in(&f.ww_lib, &["add", "-N", "newf.txt"]);

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("the edits were carried onto"), "{said}");
    assert!(!said.contains("newf.txt"), "{said}");
    assert_eq!(
        common::git_in(
            &f.ww_lib,
            &["diff", "--cached", "--name-only", "--", "README.md"]
        ),
        "README.md"
    );
    assert_eq!(
        common::git_in(&f.ww_lib, &["diff", "--name-only", "--", "newf.txt"]),
        "newf.txt",
        "still intended for adding, its content unstaged"
    );
    assert_eq!(
        read(&f.ww_lib.join("newf.txt")).as_deref(),
        Some("new work\n")
    );
}

/// An entry only intended for adding beside a both-file: the stash refuses
/// it, and the set-back judgment prints the unstage that clears it before
/// An entry only intended for adding beside an edit the move conflicts
/// with: the set-aside keeps the edit in its restore point and brings the checkout
/// to the tip, and the entry stays intended for adding with its file as it
/// was; nothing printed names a stash.
#[test]
fn an_intent_to_add_entry_beside_a_set_aside_stays_intended_for_adding() {
    let f = fixture();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();
    std::fs::write(f.ww_lib.join("newf.txt"), "new work\n").unwrap();
    common::git_in(&f.ww_lib, &["add", "-N", "newf.txt"]);

    let out = common::cli::run(&set_aside(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert_eq!(
        common::git_in(&f.ww_lib, &["symbolic-ref", "--short", "HEAD"]),
        "ww/project",
        "{said}"
    );
    assert_eq!(
        read(&f.ww_lib.join("notes.txt")).as_deref(),
        Some("three\n"),
        "{said}"
    );
    let kept = set_asides(&f.ww_lib);
    assert_eq!(kept.len(), 1, "{said}");
    assert_eq!(
        common::git_in(&f.ww_lib, &["show", &format!("{}:notes.txt", kept[0].1)]),
        "mine"
    );
    assert_eq!(
        read(&f.ww_lib.join("newf.txt")).as_deref(),
        Some("new work\n")
    );
    assert_eq!(
        common::git_in(&f.ww_lib, &["diff", "--name-only", "--", "newf.txt"]),
        "newf.txt",
        "still intended for adding, its content unstaged"
    );
}

/// A carry walked away from, then a second move of the branch adding a
/// file where an ignored one of the operator's stands: the rerun holds the
/// checkout as the first run would, writing nothing over the ignored file,
/// and its printed choices, run as printed, finish with the file kept.
#[test]
fn a_rerun_from_set_back_holds_over_an_ignored_file_the_branch_now_adds() {
    let f = fixture();
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    walk_away_from_a_carry(&f);
    f.move_from_elsewhere("ww/project", "x.log", "theirs log\n");
    let exclude = PathBuf::from(common::git_in(
        &f.ww_lib,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ))
    .join("info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(&exclude, "x.log\n").unwrap();
    std::fs::write(f.ww_lib.join("x.log"), "my log\n").unwrap();

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let stderr = common::cli::refused(&out, State::EditsSetBack);
    assert!(stderr.contains("move out of the way"), "{stderr}");
    assert!(
        listing_under(&stderr, "edits set back").contains(&"x.log".to_owned()),
        "{stderr}"
    );
    assert_eq!(read(&f.ww_lib.join("x.log")).as_deref(), Some("my log\n"));
    std::fs::create_dir_all(&f.scratch).unwrap();
    std::fs::rename(f.ww_lib.join("x.log"), f.scratch.join("x.log")).unwrap();
    let out = run_printed(&stderr, "merge-edited-drift", &f.ww);

    let said = common::cli::describe(&out);
    assert!(on_branch(&f.ww_lib), "{said}");
    assert_eq!(
        read(&f.ww_lib.join("x.log")).as_deref(),
        Some("theirs log\n")
    );
    assert_eq!(read(&f.scratch.join("x.log")).as_deref(), Some("my log\n"));
}

/// An edit beside an ignored file of the operator's where the move adds
/// one: the first run offers the choice the rerun does, moving the file out
/// of the way, and run as printed it finishes, both copies kept.
#[test]
fn an_ignored_file_where_the_move_adds_one_is_moved_aside_then_merged() {
    let f = fixture();
    commit_file(&f.ww_lib, "u.txt", "a\nm\nm\nm\nb\n", "u");
    let exclude = PathBuf::from(common::git_in(
        &f.ww_lib,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ))
    .join("info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(&exclude, "x.log\n").unwrap();
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("u.txt"), "a2\nm\nm\nm\nb\n").unwrap();
        std::fs::write(elsewhere.join("x.log"), "theirs log\n").unwrap();
        common::git_in(elsewhere, &["add", "-f", "x.log"]);
    });
    std::fs::write(f.ww_lib.join("u.txt"), "a\nm\nm\nm\nb2\n").unwrap();
    std::fs::write(f.ww_lib.join("x.log"), "my log\n").unwrap();

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let stderr = common::cli::refused(&out, State::EditsMovedAndEdited);
    assert!(stderr.contains("move out of the way"), "{stderr}");
    assert!(!stderr.contains("add -f"), "{stderr}");
    assert!(
        listing_under(&stderr, "edits moved and edited").contains(&"x.log".to_owned()),
        "{stderr}"
    );
    std::fs::create_dir_all(&f.scratch).unwrap();
    std::fs::rename(f.ww_lib.join("x.log"), f.scratch.join("x.log")).unwrap();
    let out = run_printed(&stderr, "merge-edited-drift", &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("the edits were carried onto"), "{said}");
    assert!(on_branch(&f.ww_lib), "{said}");
    assert_eq!(
        read(&f.ww_lib.join("u.txt")).as_deref(),
        Some("a2\nm\nm\nm\nb2\n")
    );
    assert_eq!(
        read(&f.ww_lib.join("x.log")).as_deref(),
        Some("theirs log\n")
    );
    assert_eq!(read(&f.scratch.join("x.log")).as_deref(), Some("my log\n"));
}

/// `rwv` run in `dir` with a `git` first on `PATH` that fails every listing
/// of ignored files and passes every other call to the real one.
#[cfg(not(feature = "jj-engine"))]
#[cfg(unix)]
fn run_with_ignored_listing_failing(f: &Fixture, args: &[&str], dir: &Path) -> String {
    let bin = f.scratch.join("failing-git");
    std::fs::create_dir_all(&bin).unwrap();
    let real = String::from_utf8(
        crate::common::cleared_env::command("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let wrapper = bin.join("git");
    common::write_executable(
        &wrapper,
        format!(
            "#!/bin/sh\ncase \" $* \" in *\" --others --ignored --exclude-standard \"*) \
             echo 'fatal: the listing failed' >&2; exit 128;; esac\nexec {} \"$@\"\n",
            real.trim()
        ),
    );
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let out = common::rwv_std()
        .args(args)
        .current_dir(dir)
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    common::cli::describe(&out)
}

/// The files the VCS does not compare cannot be listed: the merge holds the
/// checkout on its first run and on a rerun from set back, writing nothing,
/// and says why; once the listing works the merge finishes.
#[cfg(not(feature = "jj-engine"))]
#[cfg(unix)]
#[test]
fn a_failed_listing_of_uncompared_files_holds_the_merge_first_and_on_a_rerun() {
    let f = fixture();
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    let head = common::git_in(&f.ww_lib, &["rev-parse", "HEAD"]);

    let said = run_with_ignored_listing_failing(&f, &merge(&f.ww_lib), &f.ww);

    assert!(said.contains("edits moved and edited"), "{said}");
    assert!(
        said.contains("could not be listed, so no restore point"),
        "{said}"
    );
    assert!(
        said.contains("clear what the VCS says stopped it"),
        "{said}"
    );
    assert_eq!(common::git_in(&f.ww_lib, &["rev-parse", "HEAD"]), head);
    assert_eq!(read(&f.ww_lib.join("notes.txt")).as_deref(), Some("mine\n"));

    walk_away_from_a_carry(&f);
    assert!(!on_branch(&f.ww_lib));
    let back = common::git_in(&f.ww_lib, &["rev-parse", "HEAD"]);

    let said = run_with_ignored_listing_failing(&f, &merge(&f.ww_lib), &f.ww);

    assert!(said.contains("edits set back"), "{said}");
    assert!(
        said.contains("could not be listed, so no restore point"),
        "{said}"
    );
    assert!(
        said.contains("clear what the VCS says stopped it"),
        "{said}"
    );
    assert_eq!(common::git_in(&f.ww_lib, &["rev-parse", "HEAD"]), back);
    assert!(!on_branch(&f.ww_lib), "{said}");
    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);
    let said = common::cli::describe(&out);
    assert!(on_branch(&f.ww_lib), "{said}");
}

fn on_branch(repo: &Path) -> bool {
    common::git()
        .args(["symbolic-ref", "-q", "HEAD"])
        .current_dir(repo)
        .output()
        .unwrap()
        .status
        .success()
}

/// The branch a set-back checkout left is taken by another worktree: the
/// merge's refusal names where, offers freeing it, and once freed the
/// printed merge finishes.
#[test]
fn a_set_back_checkout_whose_branch_is_taken_is_offered_freeing_it() {
    let f = fixture();
    set_back_by_a_walk_away(&f);
    let other = f.scratch.join("taker");
    common::git_in(
        &f.primary_lib,
        &[
            "worktree",
            "add",
            "-q",
            other.to_str().unwrap(),
            "ww/project",
        ],
    );

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let stderr = common::cli::refused(&out, State::EditsSetBack);
    assert!(stderr.contains("is checked out at"), "{stderr}");
    assert!(stderr.contains("out of the other checkout"), "{stderr}");
    assert!(!stderr.contains("move out of the way"), "{stderr}");
    common::git_in(
        &f.primary_lib,
        &["worktree", "remove", other.to_str().unwrap()],
    );
    let out = run_printed(&stderr, "merge-edited-drift", &f.ww);
    let said = common::cli::describe(&out);
    assert!(on_branch(&f.ww_lib), "{said}");
}

/// The branch a set-back checkout left was deleted: the merge's refusal says
/// so and offers creating it again; once created, the printed merge finishes.
#[test]
fn a_set_back_checkout_whose_branch_is_gone_is_offered_creating_it_again() {
    let f = fixture();
    set_back_by_a_walk_away(&f);
    let tip = common::git_in(&f.primary_lib, &["rev-parse", "ww/project"]);
    common::git_in(&f.primary_lib, &["branch", "-q", "-D", "ww/project"]);

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let stderr = common::cli::refused(&out, State::EditsSetBack);
    assert!(stderr.contains("no longer exists"), "{stderr}");
    assert!(stderr.contains("create the branch it left"), "{stderr}");
    assert!(!stderr.contains("move out of the way"), "{stderr}");
    common::git_in(&f.primary_lib, &["branch", "-q", "ww/project", &tip]);
    let out = run_printed(&stderr, "merge-edited-drift", &f.ww);
    let said = common::cli::describe(&out);
    assert!(on_branch(&f.ww_lib), "{said}");
}

/// A set-back checkout under `rwv update`, `rwv switch` and `rwv status`:
/// each names it set back, beside no `alignment detached` line and no choice
/// that runs `rwv update` or `rwv lock --commit`.
#[test]
fn update_switch_and_status_name_a_set_back_checkout_alone() {
    let f = fixture();
    set_back_by_a_walk_away(&f);
    for verb in [&["update"][..], &["switch", "ww/project"], &["status"]] {
        let out = common::cli::run(verb, &f.ww);
        let said = common::cli::describe(&out);
        assert!(said.contains("set back"), "{verb:?}:\n{said}");
        assert!(!said.contains("alignment detached"), "{verb:?}:\n{said}");
        let offered = choice_lines(&said);
        assert!(
            !offered
                .iter()
                .any(|l| l == "rwv update" || l.starts_with("rwv lock --commit")),
            "{verb:?}:\n{said}"
        );
        assert!(!said.contains("rwv lock --commit"), "{verb:?}:\n{said}");
    }
}

// ---------------------------------------------------------------------------
// A checkout whose reflog holds no entry
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum NoEntry {
    ExpiredByHand,
    ExpiredWhileIdle,
    NeverLogged,
    HeadLogRemoved,
}

const NO_ENTRY: [NoEntry; 4] = [
    NoEntry::ExpiredByHand,
    NoEntry::ExpiredWhileIdle,
    NoEntry::NeverLogged,
    NoEntry::HeadLogRemoved,
];

fn fixture_without_entry(how: NoEntry) -> Fixture {
    let f = match how {
        NoEntry::NeverLogged => fixture_with_lib_config(&[("core.logAllRefUpdates", "false")]),
        _ => fixture(),
    };
    match how {
        NoEntry::ExpiredByHand => {
            common::git_in(&f.ww_lib, &["reflog", "expire", "--expire=now", "--all"]);
        }
        NoEntry::ExpiredWhileIdle => {
            let two_hundred_days_on = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                + 200 * 86400;
            let out = crate::common::cleared_env::command("git")
                .args([
                    "reflog",
                    "expire",
                    "--expire=90.days.ago",
                    "--expire-unreachable=30.days.ago",
                    "--all",
                ])
                .env("GIT_TEST_DATE_NOW", two_hundred_days_on.to_string())
                .current_dir(&f.ww_lib)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", common::cli::describe(&out));
        }
        NoEntry::NeverLogged => {}
        NoEntry::HeadLogRemoved => {
            let log = f.ww_lib.join(common::git_in(
                &f.ww_lib,
                &["rev-parse", "--git-path", "logs/HEAD"],
            ));
            std::fs::remove_file(log).unwrap();
            assert_ne!(
                common::git_in(&f.ww_lib, &["reflog", "show", "HEAD"]),
                "",
                "the branch keeps its log, which git reads for HEAD's"
            );
        }
    }
    assert_eq!(
        std::fs::metadata(f.ww_lib.join(common::git_in(
            &f.ww_lib,
            &["rev-parse", "--git-path", "logs/HEAD"]
        )))
        .map(|m| m.len())
        .unwrap_or(0),
        0,
        "{how:?}: the checkout's HEAD log holds nothing"
    );
    f
}

fn move_notes(f: &Fixture) {
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::write(elsewhere.join("new.txt"), "new\n").unwrap();
    });
}

/// The commands the `choices:` block prints.
fn printed_commands(stderr: &str) -> Vec<String> {
    choice_lines(stderr)
        .into_iter()
        .filter(|l| l.starts_with("git -C ") || l.starts_with("rwv "))
        .collect()
}

/// Run every printed command as printed, except the one that records the
/// files as edits, which no other choice composes with.
fn run_every_choice(stderr: &str, dir: &Path) {
    let commands: Vec<String> = printed_commands(stderr)
        .into_iter()
        .filter(|line| !line.contains("--take-files-as-edits "))
        .collect();
    assert!(!commands.is_empty(), "{stderr}");
    for line in &commands {
        let out = run_printed(stderr, line, dir);
        assert!(
            out.status.success(),
            "{line}:\n{}",
            common::cli::describe(&out)
        );
    }
}

/// A branch moved from another worktree under a checkout whose reflog holds
/// no entry: rwv cannot tell the move's reverse from edits, so every verb
/// holds the checkout with no choice that commits, and the printed stash
/// leaves it at HEAD.
#[test]
fn a_move_under_a_checkout_with_no_reflog_entry_is_held_with_no_commit_offered() {
    for how in NO_ENTRY {
        let f = fixture_without_entry(how);
        move_notes(&f);
        let before = path_state(&f.ww_lib, &["notes.txt", "new.txt"]);

        for verb in [&["lock"][..], &["land"]] {
            let out = common::cli::run(verb, &f.ww);
            let stderr = common::cli::refused(&out, State::EditsDriftLeftInPlace);
            assert!(
                stderr.contains("where this checkout of"),
                "{how:?} {verb:?}:\n{stderr}"
            );
            assert!(
                !common::cli::prose(&stderr).contains("commit"),
                "{how:?} {verb:?}:\n{stderr}"
            );
            assert_eq!(
                path_state(&f.ww_lib, &["notes.txt", "new.txt"]),
                before,
                "{how:?} {verb:?}: nothing was written"
            );
        }
        let said = common::cli::describe(&common::cli::run(&["doctor"], &f.ww));
        assert!(said.contains("where this checkout of"), "{how:?}:\n{said}");
        assert!(
            !said.contains("commit them if they are yours"),
            "{how:?}:\n{said}"
        );

        let out = common::cli::run(&["lock"], &f.ww);
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        run_every_choice(&stderr, &f.ww);
        assert_eq!(common::git_in(&f.ww_lib, &["status", "--porcelain"]), "");
        let out = common::cli::run(&["lock"], &f.ww);
        assert!(
            out.status.success(),
            "{how:?}:\n{}",
            common::cli::describe(&out)
        );
    }
}

/// A clean checkout with no reflog entry has nothing to tell apart.
#[test]
fn a_clean_checkout_with_no_reflog_entry_is_not_held() {
    for how in NO_ENTRY {
        let f = fixture_without_entry(how);
        assert_eq!(common::git_in(&f.ww_lib, &["status", "--porcelain"]), "");
        for verb in [&["lock"][..], &["land"], &["doctor"]] {
            let out = common::cli::run(verb, &f.ww);
            assert!(
                !common::cli::describe(&out).contains("where this checkout of"),
                "{how:?} {verb:?}:\n{}",
                common::cli::describe(&out)
            );
        }
    }
}

/// Edits in a checkout with no reflog entry are held the same way, whatever
/// the branch did: the drift cannot be ruled out, so the one choice is the
/// stash that keeps them.
#[test]
fn an_edit_in_a_checkout_with_no_reflog_entry_is_held_with_the_stash_alone() {
    let f = fixture_without_entry(NoEntry::ExpiredByHand);
    std::fs::write(f.ww_lib.join("README.md"), "edited\n").unwrap();

    let out = common::cli::run(&["lock"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsDriftLeftInPlace);
    assert!(stderr.contains("where this checkout of"), "{stderr}");
    let printed = printed_commands(&stderr);
    assert_eq!(printed.len(), 2, "{stderr}");
    assert!(
        printed
            .iter()
            .any(|line| line.contains("rwv doctor --fix --take-files-as-edits ")),
        "{stderr}"
    );
    run_every_choice(&stderr, &f.ww);
    assert_eq!(common::git_in(&f.ww_lib, &["status", "--porcelain"]), "");
}

/// `--take-files-as-edits` ends the hold of a checkout with no record of
/// where it stood without writing a file: the differences read as edits, the
/// landing no longer refuses them as drift, and the checkout is as it was.
#[test]
fn take_files_as_edits_records_an_unrecorded_checkout_and_writes_no_file() {
    for how in NO_ENTRY {
        let f = fixture_without_entry(how);
        std::fs::write(f.ww_lib.join("README.md"), "edited\n").unwrap();
        let before = common::git_in(&f.ww_lib, &["status", "--porcelain"]);
        let out = common::cli::run(&["lock"], &f.ww);
        common::cli::refused(&out, State::EditsDriftLeftInPlace);

        let out = common::cli::run(&take_files_as_edits(&f.ww_lib), &f.ww);

        let said = common::cli::describe(&out);
        assert!(
            said.contains("recorded that its files stand on its branch's tip"),
            "{how:?}:\n{said}"
        );
        assert!(
            !said.contains("drift could not be read"),
            "{how:?}:\n{said}"
        );
        assert_eq!(
            common::git_in(&f.ww_lib, &["status", "--porcelain"]),
            before,
            "{how:?}: no file was written"
        );
        assert_eq!(
            read(&f.ww_lib.join("README.md")).as_deref(),
            Some("edited\n")
        );
        let out = common::cli::run(&["lock"], &f.ww);
        common::cli::refused(&out, State::EditsDirty);
    }
}

/// Without the flag `--fix` writes nothing to such a checkout and names it.
#[test]
fn doctor_fix_without_take_files_as_edits_leaves_an_unrecorded_checkout_held() {
    let f = fixture_without_entry(NoEntry::ExpiredByHand);
    std::fs::write(f.ww_lib.join("README.md"), "edited\n").unwrap();

    let out = common::cli::run(&["doctor", "--fix"], &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("drift could not be read"), "{said}");
    assert!(said.contains("--take-files-as-edits"), "{said}");
    let out = common::cli::run(&["lock"], &f.ww);
    common::cli::refused(&out, State::EditsDriftLeftInPlace);
}

/// The flag is a consent to `--fix`'s write, so it is refused without it.
#[test]
fn take_files_as_edits_is_refused_without_fix() {
    let f = fixture();
    let out = common::cli::run(
        &["doctor", "--take-files-as-edits", leaked(&f.ww_lib)],
        &f.ww,
    );
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("--fix"),
        "{}",
        common::cli::describe(&out)
    );
}

/// A checkout that holds a record of where it stood is already in the state
/// the flag produces: the run writes nothing and says so.
#[test]
fn take_files_as_edits_writes_nothing_to_a_recorded_checkout() {
    let f = fixture();
    std::fs::write(f.ww_lib.join("README.md"), "edited\n").unwrap();
    let log = common::git_in(&f.ww_lib, &["reflog", "show", "HEAD"]);

    let out = common::cli::run(&take_files_as_edits(&f.ww_lib), &f.ww);

    assert!(
        common::cli::describe(&out).contains("already recorded; nothing to do"),
        "{}",
        common::cli::describe(&out)
    );
    assert_eq!(common::git_in(&f.ww_lib, &["reflog", "show", "HEAD"]), log);
}

/// Whether the installed git creates repositories on the reftable ref storage.
#[cfg(not(feature = "jj-engine"))]
fn makes_reftable() -> bool {
    let version = common::git_in(Path::new("."), &["version"]);
    let release: Vec<u32> = version
        .trim_start_matches("git version ")
        .split('.')
        .take(2)
        .filter_map(|n| n.parse().ok())
        .collect();
    let makes = release.as_slice() >= [2, 45].as_slice();
    if !makes {
        common::report_skip(&format!("{version} creates no reftable repository"));
    }
    makes
}

/// On the reftable ref storage, which keeps no log file per worktree, a
/// checkout whose own log was emptied while the branch's log kept the move
/// is held as one, with no commit offered, as on the files storage.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_move_under_a_checkout_with_an_emptied_log_is_held_on_reftable() {
    if !makes_reftable() {
        return;
    }
    let f = fixture_with_lib(&["--ref-format=reftable"], &[]);
    assert_eq!(
        common::git_in(&f.ww_lib, &["rev-parse", "--show-ref-format"]),
        "reftable"
    );
    move_notes(&f);
    common::git_in(&f.ww_lib, &["reflog", "expire", "--expire=now", "HEAD"]);

    let out = common::cli::run(&["lock"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsDriftLeftInPlace);
    assert!(
        stderr.contains("holds no record of where this checkout"),
        "{stderr}"
    );
    assert!(!common::cli::prose(&stderr).contains("commit"), "{stderr}");
    run_every_choice(&stderr, &f.ww);
    let out = common::cli::run(&["lock"], &f.ww);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
}

/// A checkout with no record of where it stood, clean but for a path marked
/// to be added with no content: the stash cannot run over that mark, so the
/// hold unmarks it first, and every printed line runs as printed.
#[test]
fn a_held_checkout_with_a_path_marked_to_be_added_is_offered_unmarking_it_first() {
    let f = fixture_without_entry(NoEntry::ExpiredByHand);
    std::fs::write(f.ww_lib.join("marked.txt"), "marked\n").unwrap();
    common::git_in(&f.ww_lib, &["add", "-N", "marked.txt"]);

    let out = common::cli::run(&["lock"], &f.ww);

    let stderr = common::cli::refused(&out, State::EditsDriftLeftInPlace);
    assert_eq!(printed_commands(&stderr).len(), 3, "{stderr}");
    assert!(!common::cli::prose(&stderr).contains("commit"), "{stderr}");
    run_every_choice(&stderr, &f.ww);
    assert_eq!(
        read(&f.ww_lib.join("marked.txt")).as_deref(),
        Some("marked\n")
    );
    let out = common::cli::run(&["lock"], &f.ww);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
}

/// The branch rewritten under a checkout that edited nothing, moved to a
/// sibling commit or back to an ancestor: the checkout's record names a
/// commit its branch no longer contains, so its differences cannot be told
/// from edits. Every verb holds it naming both commits, with no commit
/// offered, and the printed stash leaves it at the branch's new tip and ends
/// the hold.
#[test]
fn a_branch_rewritten_under_a_checkout_is_held_with_no_commit_offered() {
    for sideways in [true, false] {
        let f = fixture();
        let stood = common::git_in(&f.ww_lib, &["rev-parse", "HEAD"]);
        let rewritten = if sideways {
            let elsewhere = f.scratch.join("rewrite");
            common::git_in(
                &f.primary_lib,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "--detach",
                    elsewhere.to_str().unwrap(),
                    "ww/project~1",
                ],
            );
            commit_file(&elsewhere, "other.txt", "other\n", "rewritten")
        } else {
            common::git_in(&f.ww_lib, &["rev-parse", "HEAD~1"])
        };
        common::git_in(
            &f.primary_lib,
            &["update-ref", "refs/heads/ww/project", &rewritten],
        );
        let before = path_state(&f.ww_lib, &["feature.txt", "other.txt"]);

        for verb in [&["lock"][..], &["land"]] {
            let out = common::cli::run(verb, &f.ww);
            let stderr = common::cli::refused(&out, State::EditsDriftLeftInPlace);
            assert!(
                stderr.contains(&stood[..12]) && stderr.contains(&rewritten[..12]),
                "{verb:?}:\n{stderr}"
            );
            assert!(stderr.contains("does not contain"), "{verb:?}:\n{stderr}");
            assert!(!stderr.contains(" commit\n"), "{verb:?}:\n{stderr}");
            assert_eq!(
                path_state(&f.ww_lib, &["feature.txt", "other.txt"]),
                before,
                "{verb:?}"
            );
        }
        let said = common::cli::describe(&common::cli::run(&["doctor"], &f.ww));
        assert!(said.contains("does not contain"), "{said}");

        let out = common::cli::run(&["lock"], &f.ww);
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(printed_commands(&stderr).len(), 1, "{stderr}");
        run_every_choice(&stderr, &f.ww);
        assert_eq!(common::git_in(&f.ww_lib, &["rev-parse", "HEAD"]), rewritten);
        assert_eq!(common::git_in(&f.ww_lib, &["status", "--porcelain"]), "");
        let out = common::cli::run(&["lock"], &f.ww);
        let said = common::cli::describe(&out);
        assert!(!said.contains("drift left in place"), "{said}");
    }
}

/// With `core.fileMode=false` git reads no exec bit from disk: a refresh
/// killed between its writes, then files reading executable as on a mount
/// that records none, is finished by the next verb, not held as edited.
#[cfg(unix)]
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_killed_refresh_where_the_checkout_reads_no_exec_bit_is_finished() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture_with_lib_config(&[("core.fileMode", "false")]);
    move_notes(&f);
    drop(held_landing(&f, "bringup-files"));
    for file in ["notes.txt", "new.txt"] {
        let path = f.ww_lib.join(file);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    without_the_killed_landing(&f);

    let out = common::cli::run(&["lock"], &f.ww);

    let said = common::cli::describe(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("refreshed drift"), "{said}");
    assert_eq!(common::git_in(&f.ww_lib, &["status", "--porcelain"]), "");
}

// ---------------------------------------------------------------------------
// A refresh stopped between its writes, and index-only returns after a hand
// refresh
// ---------------------------------------------------------------------------

fn move_changing_two_and_adding_one(f: &Fixture) {
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
        std::fs::write(elsewhere.join("spare.txt"), "spare moved\n").unwrap();
        std::fs::write(elsewhere.join("new.txt"), "new\n").unwrap();
    });
}

fn index_entry(repo: &Path, path: &str) -> String {
    common::git_in(repo, &["ls-files", "-s", "--", path])
}

/// A landing killed between the refresh's two writes, then one moved file
/// staged by hand: the files that are still unstaged are the refresh's to
/// finish, with no commit offered that would record the move's reverse.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_hand_add_of_one_file_after_a_refresh_killed_between_its_writes_is_finished_by_the_next_verb() {
    let f = fixture();
    move_changing_two_and_adding_one(&f);
    drop(held_landing(&f, "bringup-files"));
    common::git_in(&f.ww_lib, &["add", "notes.txt"]);
    assert_eq!(
        read(&f.ww_lib.join("spare.txt")).as_deref(),
        Some("spare moved\n")
    );

    without_the_killed_landing(&f);
    let out = common::cli::run(&["lock"], &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("refreshed drift"), "{said}");
    assert!(said.contains("spare.txt"), "{said}");
    assert!(!common::cli::prose(&said).contains("commit"), "{said}");
    assert_eq!(
        common::git_in(&f.ww_lib, &["status", "--porcelain"]),
        "",
        "{said}"
    );
    assert_eq!(
        read(&f.ww_lib.join("spare.txt")).as_deref(),
        Some("spare moved\n")
    );
}

/// After a refresh by hand, a staged-only return of one moved file
/// (`git reset <old> -- <file>`) leaves its index entry at the old tip beside
/// HEAD's file, the shape a stopped refresh leaves, so the next verb resets
/// the entry. The file's bytes are untouched and the content the staging held
/// is in history.
#[test]
fn a_staged_only_return_of_one_file_after_a_hand_refresh_has_its_entry_reset() {
    let f = fixture();
    move_changing_two_and_adding_one(&f);
    common::git_in(&f.ww_lib, &["checkout", "HEAD", "--", "."]);
    common::git_in(&f.ww_lib, &["reset", "-q", "HEAD~1", "--", "spare.txt"]);
    assert_eq!(
        common::git_in(&f.ww_lib, &["status", "--porcelain"]),
        "MM spare.txt"
    );

    let out = common::cli::run(&["lock"], &f.ww);

    let said = common::cli::describe(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("these paths held"), "{said}");
    assert_eq!(common::git_in(&f.ww_lib, &["status", "--porcelain"]), "");
    assert_eq!(
        read(&f.ww_lib.join("spare.txt")).as_deref(),
        Some("spare moved\n")
    );
}

/// After a refresh by hand, `git rm --cached` of a file the move added
/// leaves no index entry beside HEAD's file, which reads as a stopped refresh
/// too: the next verb tracks the file again and leaves its bytes.
#[test]
fn an_untracked_added_file_after_a_hand_refresh_is_tracked_again() {
    let f = fixture();
    move_changing_two_and_adding_one(&f);
    common::git_in(&f.ww_lib, &["checkout", "HEAD", "--", "."]);
    common::git_in(&f.ww_lib, &["rm", "-q", "--cached", "new.txt"]);
    assert_eq!(index_entry(&f.ww_lib, "new.txt"), "");

    let out = common::cli::run(&["lock"], &f.ww);

    let said = common::cli::describe(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("new.txt"), "{said}");
    assert_ne!(index_entry(&f.ww_lib, "new.txt"), "", "{said}");
    assert_eq!(read(&f.ww_lib.join("new.txt")).as_deref(), Some("new\n"));
    assert_eq!(common::git_in(&f.ww_lib, &["status", "--porcelain"]), "");
}

/// Edits held for want of a reflog entry, stashed as printed and taken back:
/// where git writes an entry for that, the next verb judges them as any
/// edits, with the commit choice back; where the setting stops git writing
/// one, the hold names the setting, and turning it on is the exit.
#[test]
fn the_printed_stash_and_its_pop_end_the_hold_unless_the_setting_forbids_an_entry() {
    for how in NO_ENTRY {
        let f = fixture_without_entry(how);
        std::fs::write(f.ww_lib.join("README.md"), "edited\n").unwrap();
        let out = common::cli::run(&["lock"], &f.ww);
        let stderr = common::cli::refused(&out, State::EditsDriftLeftInPlace);
        let off = matches!(how, NoEntry::NeverLogged);
        assert_eq!(
            stderr.contains("core.logAllRefUpdates"),
            off,
            "{how:?}:\n{stderr}"
        );
        assert!(
            stderr.contains("taking back what was set aside"),
            "{how:?}:\n{stderr}"
        );
        run_every_choice(&stderr, &f.ww);
        common::git_in(&f.ww_lib, &["stash", "pop", "-q"]);

        let out = common::cli::run(&["lock"], &f.ww);

        if off {
            let stderr = common::cli::refused(&out, State::EditsDriftLeftInPlace);
            assert!(stderr.contains("core.logAllRefUpdates"), "{stderr}");
            let printed = stderr
                .split(&format!("VCS action ({}: `", common::ENGINE))
                .nth(1)
                .and_then(|rest| rest.split('`').next())
                .unwrap_or_else(|| panic!("no VCS action printed:\n{stderr}"));
            let words: Vec<&str> = printed.split_whitespace().collect();
            let ran = crate::common::cleared_env::command(words[0])
                .args(&words[1..])
                .output()
                .unwrap();
            assert!(
                ran.status.success(),
                "{printed}:\n{}",
                common::cli::describe(&ran)
            );
            common::git_in(&f.ww_lib, &["stash", "push", "-q"]);
            common::git_in(&f.ww_lib, &["stash", "pop", "-q"]);
            let out = common::cli::run(&["lock"], &f.ww);
            common::cli::refused(&out, State::EditsDirty);
        } else {
            let stderr = common::cli::refused(&out, State::EditsDirty);
            assert!(stderr.contains(" commit"), "{how:?}:\n{stderr}");
        }
    }
}

#[test]
fn a_word_naming_a_place_is_not_text_an_absence_is_asserted_of() {
    assert_eq!(
        common::cli::prose("move /tmp/commit-test/a out, then C:\\commit\\b stays"),
        "move out, then stays"
    );
}

/// The carry restore point the marker or record in `lib` names, its ref deleted by
/// hand: the name and the commit the ref held.
fn backup_unanchored(f: &Fixture) -> (String, String) {
    let listed = common::git_in(
        &f.ww_lib,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/rwv/backup/",
        ],
    );
    let (refname, commit) = listed
        .lines()
        .find(|l| l.contains("/carry-"))
        .and_then(|l| l.split_once(' '))
        .unwrap_or_else(|| panic!("no carry restore point stands:\n{listed}"));
    let (refname, commit) = (refname.to_owned(), commit.to_owned());
    common::git_in(&f.ww_lib, &["update-ref", "-d", &refname]);
    let name = refname.trim_start_matches("refs/rwv/backup/").to_owned();
    (name, commit)
}

#[cfg(feature = "jj-engine")]
fn common_dir(f: &Fixture) -> PathBuf {
    repoweave::path_spelling::printed_path(common::git_in(
        &f.ww_lib,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ))
}

fn backup_tip(f: &Fixture, name: &str) -> String {
    let out = common::git()
        .args([
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/rwv/backup/{name}"),
        ])
        .current_dir(&f.ww_lib)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A carry killed with its marker standing, its restore point's ref then deleted:
/// status and doctor name the restore point and leave it, and finishing the carry
/// names it again before anything else, then finishes onto the branch.
#[test]
fn a_carry_interrupted_with_its_backup_unnamed_names_it_again_and_finishes() {
    let f = fixture();
    edited_against_a_move(&f);
    killed_at(&f, &merge(&f.ww_lib), "carry-written");
    let (name, commit) = backup_unanchored(&f);

    let out = common::cli::run(&["status"], &f.ww);
    let said = common::cli::describe(&out);
    assert!(
        said.contains("unanchored") && said.contains(&name),
        "{said}"
    );
    let out = common::cli::run(&["doctor"], &f.ww);
    let said = common::cli::describe(&out);
    assert!(
        said.contains("unanchored-restore-point") && said.contains(&name),
        "{said}"
    );
    assert_eq!(backup_tip(&f, &name), "", "status and doctor only report");

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);
    let said = common::cli::describe(&out);
    assert!(on_branch(&f.ww_lib), "{said}");
    assert_eq!(backup_tip(&f, &name), commit, "{said}");
}

/// The same carry, the ref deleted: walking away names the restore point again
/// first, then puts the checkout back as it holds it.
#[test]
fn a_walk_away_from_a_carry_whose_backup_lost_its_name_names_it_again() {
    let f = fixture();
    edited_against_a_move(&f);
    killed_at(&f, &merge(&f.ww_lib), "carry-written");
    let (name, commit) = backup_unanchored(&f);

    let out = common::cli::run(&["restore-point", "restore", LIB, &name, "--whole"], &f.ww);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(backup_tip(&f, &name), commit);
}

/// On the jj engine the same killed carry is put back whole by the next command
/// that writes there, so the edits need no restore point: here its commit is
/// gone from the store too.
#[cfg(feature = "jj-engine")]
#[test]
fn a_killed_carry_whose_backup_is_gone_is_put_back_with_its_edits() {
    let f = fixture();
    edited_against_a_move(&f);
    let edited = ["notes.txt", "README.md"].map(|file| read(&f.ww_lib.join(file)));
    killed_at(&f, &merge(&f.ww_lib), "carry-written");
    let (name, commit) = backup_unanchored(&f);
    let (within, rest) = commit.split_at(2);
    std::fs::remove_file(common_dir(&f).join("objects").join(within).join(rest)).unwrap();

    let out = common::cli::run(&["restore-point", "restore", LIB, &name, "--whole"], &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("is put back as it was before"), "{said}");
    let now = ["notes.txt", "README.md"].map(|file| read(&f.ww_lib.join(file)));
    assert_eq!(now, edited, "{said}");
    assert_eq!(out.status.code(), Some(1), "{said}");
    let last = String::from_utf8_lossy(&out.stderr)
        .lines()
        .last()
        .unwrap_or_default()
        .to_owned();
    assert!(
        last.contains("the edits are in") && last.contains("again"),
        "the last line says the edits are back: {said}"
    );
}

/// A killed carry's note as an earlier build wrote it, with no commit of the
/// restore point it names: nothing is settled by it, and the refusal's way out
/// leaves the edits in that restore point.
#[cfg(feature = "jj-engine")]
#[test]
fn a_killed_carry_whose_note_lacks_its_backups_commit_is_refused_with_the_edits_kept() {
    let f = fixture();
    edited_against_a_move(&f);
    let files = || ["notes.txt", "README.md"].map(|file| read(&f.ww_lib.join(file)));
    let edited = files();
    killed_at(&f, &merge(&f.ww_lib), "carry-written");
    let at = common_dir(&f).join("rwv-store-writing");
    let mut note: serde_json::Value = serde_json::from_slice(&std::fs::read(&at).unwrap()).unwrap();
    let keeps = note.as_object_mut().unwrap().remove("keeps").unwrap();
    let name = keeps["name"].as_str().unwrap();
    std::fs::write(&at, note.to_string()).unwrap();
    let cut_short = files();

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(common::names_path(&said, &f.ww_lib), "{said}");
    for told in [name, "earlier build", "doctor --fix --abandon-interrupted"] {
        assert!(said.contains(told), "{told}: {said}");
    }
    assert_eq!(files(), cut_short, "{said}");
    assert_eq!(std::fs::read_to_string(&at).unwrap(), note.to_string());

    common::cli::run(&["doctor", "--fix", "--abandon-interrupted"], &f.ww);
    let out = common::cli::run(&["restore-point", "restore", LIB, name, "--whole"], &f.ww);
    assert_eq!(files(), edited, "{}", common::cli::describe(&out));
}

/// A carry held by its branch moving again, its restore point's ref then
/// deleted: doctor reports the restore point, and once the conflict is
/// resolved the flag run again continues the stop and names it again first.
#[test]
fn continuing_a_carrys_stop_names_its_backup_again() {
    let f = fixture();
    let mut tip = String::new();
    let said = carry_held_by(&f, |f| {
        tip = f.move_with("ww/project", |elsewhere| {
            std::fs::write(elsewhere.join("spare.txt"), "moved again\n").unwrap();
        });
    });
    assert!(said.contains("moved again"), "{said}");
    let (name, commit) = backup_unanchored(&f);
    let out = common::cli::run(&["doctor"], &f.ww);
    let reported = common::cli::describe(&out);
    assert!(
        reported.contains("unanchored-restore-point") && reported.contains(&name),
        "{reported}"
    );
    assert_eq!(backup_tip(&f, &name), "", "doctor only reports");
    resolve_notes(&f);

    the_same_command_carries_on(&f, &said, &tip);

    assert_eq!(backup_tip(&f, &name), commit);
}

/// A carry walked away from leaves the checkout set back, its record naming
/// the restore point; the ref deleted, `rwv doctor --fix` names it again.
#[test]
fn doctor_fix_names_a_set_back_carrys_backup_again() {
    let f = fixture();
    set_back_by_a_walk_away(&f);
    let (name, commit) = backup_unanchored(&f);

    let out = common::cli::run(&["doctor", "--fix"], &f.ww);
    let said = common::cli::describe(&out);
    assert!(
        said.contains("[fixed] core: unanchored-restore-point") && said.contains(&name),
        "{said}"
    );
    assert_eq!(backup_tip(&f, &name), commit, "{said}");
}

/// A carry killed once it has marked itself writing, before any file is
/// written: the checkout reads `carry interrupted`, or on the jj engine is put
/// back as it was, and the flag finishes it onto the branch, the edit carried.
#[test]
fn a_carry_killed_before_its_file_writes_is_finished_onto_the_branch() {
    let f = fixture();
    edited_against_a_move(&f);
    held_at(&f, &f.ww, &merge(&f.ww_lib), "carry-writing").kill();
    let judged = match common::ENGINE {
        "jj" => State::EditsMovedAndEdited,
        _ => State::EditsCarryInterrupted,
    };

    for verb in [&["land"][..], &["lock"], &["doctor", "--fix"]] {
        let out = common::cli::run(verb, &f.ww);
        common::cli::refused(&out, judged);
    }
    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("notes.txt did not merge"), "{said}");
    assert!(on_branch(&f.ww_lib), "{said}");
    assert_eq!(
        read(&f.ww_lib.join("README.md")).as_deref(),
        Some("init\nmy readme edit\n")
    );
}

/// A carry killed once it has marked itself writing: status names the restore
/// point that keeps the edits, and the command it suggests runs.
#[test]
fn a_cut_short_carrys_status_names_its_restore_point_and_the_command_runs() {
    let f = fixture();
    edited_against_a_move(&f);
    held_at(&f, &f.ww, &merge(&f.ww_lib), "carry-writing").kill();

    let out = common::cli::run(&["status"], &f.ww);
    let said = common::cli::describe(&out);
    let backup = said
        .split("the carry's restore point is ")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| c.is_whitespace() || c == ';').next())
        .unwrap_or_default();
    assert!(backup.contains("/carry-"), "{said}");

    let out = run_printed(&said, "restore-point restore", &f.ww);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
}

/// A carry killed once written, its restore point's ref then deleted: status
/// says the carry is interrupted and prints no empty name nor a command with one.
#[test]
fn a_cut_short_carry_whose_restore_point_ref_is_gone_prints_no_empty_name() {
    let f = fixture();
    edited_against_a_move(&f);
    killed_at(&f, &merge(&f.ww_lib), "carry-written");
    backup_unanchored(&f);

    let out = common::cli::run(&["status"], &f.ww);
    let said = common::cli::describe(&out);
    assert!(said.contains("edits carry interrupted"), "{said}");
    assert!(!said.contains("restore point is )"), "{said}");
    assert!(
        !said.contains("restore-point restore github/acme/lib  "),
        "{said}"
    );
    assert!(
        !said.contains("restore-point restore github/acme/lib --whole"),
        "{said}"
    );
}

/// Every pause point of a carry's steps, the pause point inside its file
/// writes included.
#[cfg(not(feature = "jj-engine"))]
const CARRY_POINTS: [&str; 11] = [
    "carry-backup",
    "carry-marked",
    "carry-set-back",
    "carry-writing",
    "carry-file-1",
    "carry-index-written",
    "carry-written",
    "carry-attaching",
    "carry-attached",
    "carry-result-recorded",
    "carry-unmarked",
];

/// The carry held at `point` and killed, once the VCS process it left
/// running has ended: killed inside its file writes, the carry leaves its
/// git running, and every verb refuses that checkout as busy until it ends.
fn killed_at(f: &Fixture, args: &[&str], point: &str) {
    held_at(f, &f.ww, args, point).kill();
    let marker = private_file(&f.ww_lib, "rwv-marker");
    while let Some(group) = std::fs::read(&marker)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|m| m["group"].as_u64())
    {
        if !runs(group) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// `args` held at `point` inside the git it leads, then that git's process
/// group and rwv both killed: the write ends where it stands, with no git
/// left to finish it.
#[cfg(not(feature = "jj-engine"))]
#[cfg(unix)]
fn killed_with_its_git_at(f: &Fixture, args: &[&str], point: &str) {
    let held = held_at(f, &f.ww, args, point);
    let marker = private_file(&f.ww_lib, "rwv-marker");
    let group = std::fs::read(&marker)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|m| m["group"].as_u64())
        .unwrap_or_else(|| panic!("{point}: the marker names the git it leads"));
    let pgid = nix::unistd::Pid::from_raw(i32::try_from(group).unwrap());
    nix::sys::signal::killpg(pgid, nix::sys::signal::Signal::SIGKILL).unwrap();
    held.kill();
    while runs(group) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(unix)]
fn runs(group: u64) -> bool {
    let Ok(pid) = i32::try_from(group) else {
        return false;
    };
    let pid = nix::unistd::Pid::from_raw(pid);
    nix::unistd::getpgid(Some(pid)) == Ok(pid)
}

#[cfg(not(unix))]
fn runs(_group: u64) -> bool {
    false
}

fn private_file(repo: &Path, name: &str) -> PathBuf {
    repoweave::path_spelling::printed_path(common::git_in(
        repo,
        &["rev-parse", "--path-format=absolute", "--git-path", name],
    ))
}

/// A carry killed at each of its steps is finished by the flag run again:
/// the checkout ends on its branch, the conflict standing, the untouched
/// edit kept, and no marker or record of the carry left. Killed inside its
/// file writes, the git it leads finishes them where git outlives rwv; on
/// Windows git runs in a job that ends with rwv, so the write is cut short
/// with it, as when both are killed.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_carry_killed_at_each_step_is_finished_by_the_flag() {
    for point in CARRY_POINTS {
        let f = fixture();
        edited_against_a_move(&f);
        killed_at(&f, &merge(&f.ww_lib), point);

        let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

        let said = format!("{point}:\n{}", common::cli::describe(&out));
        assert!(on_branch(&f.ww_lib), "{said}");
        if cfg!(windows) && point.starts_with("carry-file-") {
            cut_short_inside_a_file_write(&f, &said);
        } else {
            let notes = read(&f.ww_lib.join("notes.txt")).unwrap_or_else(|| {
                panic!(
                    "no notes.txt: {said}\n{}",
                    common::git_in(&f.ww_lib, &["status", "--porcelain"])
                )
            });
            assert!(
                notes.contains("mine") && notes.contains("three"),
                "{said}\n{notes}"
            );
        }
        assert_eq!(
            read(&f.ww_lib.join("README.md")).as_deref(),
            Some("init\nmy readme edit\n"),
            "{said}"
        );
        assert!(!private_file(&f.ww_lib, "rwv-marker").exists(), "{said}");
        assert!(!private_file(&f.ww_lib, "rwv-record").exists(), "{said}");
    }
}

/// A carry whose git is killed with it inside its file writes is finished
/// by the flag run again: the file it was writing reads as changed after
/// the stop, a conflict whose edited version the restore point keeps.
#[cfg(not(feature = "jj-engine"))]
#[cfg(unix)]
#[test]
fn a_carry_killed_with_its_git_inside_a_file_write_is_finished_by_the_flag() {
    let f = fixture();
    edited_against_a_move(&f);
    killed_with_its_git_at(&f, &merge(&f.ww_lib), "carry-file-1");

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(on_branch(&f.ww_lib), "{said}");
    cut_short_inside_a_file_write(&f, &said);
}

/// A carry killed once it has written one of its files is put back whole by
/// the flag run again, which then carries both edits.
#[cfg(feature = "jj-engine")]
#[test]
fn a_carry_killed_inside_its_file_writes_is_put_back_and_carried_by_the_flag() {
    let f = fixture();
    edited_against_a_move(&f);
    held_at(&f, &f.ww, &merge(&f.ww_lib), "carry-file-1").kill();

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(
        said.contains("what it wrote is put back as it was before"),
        "{said}"
    );
    assert!(on_branch(&f.ww_lib), "{said}");
    let notes = read(&f.ww_lib.join("notes.txt")).unwrap();
    assert!(
        notes.contains("mine") && notes.contains("three"),
        "{said}\n{notes}"
    );
    assert_eq!(
        read(&f.ww_lib.join("README.md")).as_deref(),
        Some("init\nmy readme edit\n")
    );
}

/// What the flag run again says of a carry whose git died inside its write
/// of notes.txt: the file reads as changed after the stop, a conflict whose
/// edited version the restore point keeps.
#[cfg(not(feature = "jj-engine"))]
fn cut_short_inside_a_file_write(f: &Fixture, said: &str) {
    assert!(
        said.contains("notes.txt changed after the carry stopped, or was left part-written"),
        "{said}"
    );
    let k = carry_backup_named(said);
    assert_eq!(
        common::git_in(
            &f.ww_lib,
            &["show", &format!("refs/rwv/backup/{k}:notes.txt")]
        ),
        "mine",
        "{said}"
    );
}

/// A carry killed at each step after its restore point exists is walked away from
/// by restoring that restore point whole: the edits stand as they did before the
/// carry, the checkout set back off its branch, and no marker left.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_carry_killed_at_each_step_is_walked_away_from_by_its_backup() {
    for point in &CARRY_POINTS[1..] {
        let f = fixture();
        edited_against_a_move(&f);
        killed_at(&f, &merge(&f.ww_lib), point);
        let backup = common::git_in(
            &f.ww_lib,
            &[
                "for-each-ref",
                "--format=%(refname:strip=3)",
                "refs/rwv/backup/",
            ],
        )
        .lines()
        .find(|l| l.contains("/carry-"))
        .unwrap_or_else(|| panic!("{point}: no carry restore point"))
        .to_owned();

        let out = common::cli::run(
            &["restore-point", "restore", LIB, &backup, "--whole"],
            &f.ww,
        );

        let said = format!("{point}:\n{}", common::cli::describe(&out));
        assert!(out.status.success(), "{said}");
        assert_eq!(
            read(&f.ww_lib.join("notes.txt")).as_deref(),
            Some("mine\n"),
            "{said}"
        );
        assert_eq!(
            read(&f.ww_lib.join("README.md")).as_deref(),
            Some("init\nmy readme edit\n"),
            "{said}"
        );
        assert!(!on_branch(&f.ww_lib), "{said}");
        assert!(!private_file(&f.ww_lib, "rwv-marker").exists(), "{said}");
    }
}

/// A carry killed once its restore point is kept and before its marker is
/// published: the flag run again keeps no second restore point of the same edits.
#[test]
fn a_carry_killed_once_its_backup_is_kept_keeps_one_backup_when_run_again() {
    let f = fixture();
    edited_against_a_move(&f);
    held_at(&f, &f.ww, &merge(&f.ww_lib), "carry-backup").kill();

    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(on_branch(&f.ww_lib), "{said}");
    let backups = common::git_in(
        &f.ww_lib,
        &["for-each-ref", "--format=%(refname)", "refs/rwv/backup/"],
    );
    assert_eq!(
        backups.lines().filter(|l| l.contains("/carry-")).count(),
        1,
        "{backups}\n{said}"
    );
}
/// The `checkout-interrupted keyless` report `rwv doctor` prints in `dir`.
fn keyless_interrupted_report(dir: &Path) -> String {
    let out = common::cli::run(&["doctor"], dir);
    let said = common::cli::describe(&out);
    let at = said
        .find("checkout-interrupted keyless")
        .unwrap_or_else(|| panic!("{said}"));
    let finding = &said[at..];
    finding.split("\n[").next().unwrap().to_owned()
}

fn reads_interrupted(dir: &Path) -> bool {
    let out = common::cli::run(&["doctor"], dir);
    common::cli::describe(&out).contains("checkout-interrupted")
}

/// A write no operation owns, killed, is named by `rwv doctor` with the verb
/// its table row gives, and running that verb clears the finding.
fn keyless_write_is_finished_by_the_verb_the_finding_names(
    f: &Fixture,
    verb: &str,
    finish: &[&str],
) {
    let said = keyless_interrupted_report(&f.ww);
    assert!(said.contains(verb), "the finding names {verb}: {said}");
    let out = common::cli::run(finish, &f.ww);
    assert!(
        !common::cli::describe(&out).contains("checkout-interrupted") && !reads_interrupted(&f.ww),
        "{verb} finishes it: {}",
        common::cli::describe(&out)
    );
}

#[test]
fn a_killed_carry_is_named_with_its_flag_and_that_flag_clears_it() {
    let f = fixture();
    edited_against_a_move(&f);
    killed_at(&f, &merge(&f.ww_lib), "carry-marked");

    keyless_write_is_finished_by_the_verb_the_finding_names(
        &f,
        &format!(
            "`rwv doctor --fix --merge-edited-drift {}`",
            repoweave::path_spelling::command_word(&f.ww_lib)
        ),
        &merge(&f.ww_lib),
    );
}

#[test]
fn a_killed_set_aside_is_named_with_its_flag_and_that_flag_clears_it() {
    let f = fixture();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();
    killed_at(&f, &set_aside(&f.ww_lib), "setaside-marked");

    keyless_write_is_finished_by_the_verb_the_finding_names(
        &f,
        &format!(
            "`rwv doctor --fix --set-aside-edited-drift {}`",
            repoweave::path_spelling::command_word(&f.ww_lib)
        ),
        &set_aside(&f.ww_lib),
    );
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_killed_bring_up_is_named_with_doctor_fix_and_that_clears_it() {
    let f = fixture();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    killed_at(&f, &["doctor", "--fix"], "bringup-marked");

    keyless_write_is_finished_by_the_verb_the_finding_names(
        &f,
        "`rwv doctor --fix`",
        &["doctor", "--fix"],
    );
}

/// A set-aside killed at `point`, then run again: every version stands, the
/// moved file holds the moved tip's content, the edit is in the set-aside
/// restore point the run names, and the checkout is clean and on its branch.
fn a_set_aside_killed_at(point: &str) {
    let f = fixture();
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();
    let mut command = common::rwv_std();
    command.args(set_aside(&f.ww_lib)).current_dir(&f.ww);
    common::pause::Paused::spawn(command, point, &f.scratch.join(format!("pause-{point}")))
        .unwrap_or_else(|e| panic!("the set-aside reaches {point}: {e}"))
        .kill();
    std::thread::sleep(std::time::Duration::from_millis(1100));

    let out = common::cli::run(&set_aside(&f.ww_lib), &f.ww);

    let said = common::cli::describe(&out);
    assert!(said.contains("set aside as"), "{said}");
    assert_eq!(
        read(&f.ww_lib.join("notes.txt")).as_deref(),
        Some("three\n"),
        "{said}"
    );
    let backup = set_aside_backup(&said);
    assert_eq!(
        common::git_in(&f.ww_lib, &["show", &format!("{backup}:notes.txt")]),
        "mine",
        "{said}"
    );
    assert_eq!(
        common::git_in(&f.ww_lib, &["status", "--porcelain"]),
        "",
        "{said}"
    );
    assert_eq!(
        common::git_in(&f.ww_lib, &["symbolic-ref", "--short", "HEAD"]),
        "ww/project"
    );
    assert_eq!(
        set_asides(&f.ww_lib).len(),
        1,
        "one restore point of one state across the kill and the run again: {said}"
    );
}

#[test]
fn a_set_aside_killed_as_its_marker_file_is_created_keeps_one_backup() {
    a_set_aside_killed_at("durable-file-created");
}

#[test]
fn a_set_aside_killed_as_its_marker_file_is_staged_keeps_one_backup() {
    a_set_aside_killed_at("durable-file-staged");
}

#[test]
fn a_set_aside_killed_once_its_backup_is_kept_is_set_aside_again_with_nothing_lost() {
    a_set_aside_killed_at("setaside-backup");
}

#[test]
fn a_set_aside_killed_once_marked_is_finished_by_its_flag_with_nothing_lost() {
    a_set_aside_killed_at("setaside-marked");
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_set_aside_killed_once_its_edits_are_taken_out_is_finished_by_its_flag() {
    a_set_aside_killed_at("setaside-taken-out");
}

#[test]
fn a_set_aside_killed_once_moved_is_finished_by_its_flag() {
    a_set_aside_killed_at("setaside-moved");
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_set_aside_killed_once_recorded_is_finished_by_its_flag() {
    a_set_aside_killed_at("setaside-recorded");
}

// ---------------------------------------------------------------------------
// A clean checkout whose record of its moves was cleared
// ---------------------------------------------------------------------------

fn head_log(repo: &Path) -> String {
    common::git_in(repo, &["reflog", "show", "HEAD"])
}

fn clear_head_log(repo: &Path) {
    common::git_in(repo, &["reflog", "expire", "--expire=now", "--all"]);
    assert_eq!(
        head_log(repo),
        "",
        "fixture: the checkout's HEAD log holds nothing"
    );
}

/// The landing's guard records the target's clean, unrecorded checkout as
/// housekeeping, says so in one line, and lands.
#[test]
fn a_landing_records_a_clean_unrecorded_target_checkout() {
    let f = fixture();
    clear_head_log(&f.primary_lib);

    let out = common::cli::describe(&common::cli::succeed(&["land"], &f.ww));

    assert!(
        out.contains("recorded as standing at its tip"),
        "the housekeeping is reported:\n{out}"
    );
    assert_ne!(head_log(&f.primary_lib), "", "{out}");
}

/// A record the VCS refuses to write is named, the checkout is left as it
/// was, and the landing goes on.
#[cfg(not(feature = "jj-engine"))]
#[cfg(unix)]
#[test]
fn a_record_that_cannot_be_written_never_fails_the_landing() {
    let f = fixture();
    clear_head_log(&f.primary_lib);
    let hooks = f.primary_lib.join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let tip = common::git_in(&f.primary_lib, &["rev-parse", "HEAD"]);
    common::write_executable(
        &hooks.join("reference-transaction"),
        format!(
            "#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\n\
             while read old new ref; do\n  [ \"$old\" = {tip} ] && [ \"$new\" = {tip} ] && exit 1\n\
             done\nexit 0\n"
        ),
    );

    let out = common::cli::describe(&common::cli::succeed(&["land"], &f.ww));

    assert!(
        out.contains("its record of its moves could not be written"),
        "the refused record is named:\n{out}"
    );
    assert_eq!(
        read(&f.primary_lib.join("feature.txt")).as_deref(),
        Some("feature\n"),
        "the landing went on:\n{out}"
    );
}

/// A file the VCS does not compare is an edit the record cannot vouch for:
/// neither the landing's housekeeping nor doctor records that checkout.
#[test]
fn a_checkout_holding_a_file_the_vcs_does_not_compare_is_never_recorded() {
    let f = fixture();
    common::git_in(
        &f.primary_lib,
        &["update-index", "--skip-worktree", "spare.txt"],
    );
    clear_head_log(&f.primary_lib);

    let doctor = common::cli::run(&["doctor"], &f.primary);
    assert!(
        !common::cli::describe(&doctor).contains("checkout-unrecorded-clean"),
        "{}",
        common::cli::describe(&doctor)
    );
    let landed = common::cli::run(&["land"], &f.ww);
    common::cli::run(&["doctor", "--fix"], &f.primary);

    assert_eq!(
        head_log(&f.primary_lib),
        "",
        "nothing recorded the checkout:\n{}",
        common::cli::describe(&landed)
    );
}

/// Doctor names a clean, unrecorded checkout, and `--fix` records it.
#[test]
fn doctor_reports_a_clean_unrecorded_checkout_and_fix_records_it() {
    let f = fixture();
    clear_head_log(&f.primary_lib);

    let doctor = common::cli::run(&["doctor"], &f.primary);
    let said = common::cli::describe(&doctor);
    assert!(said.contains("checkout-unrecorded-clean"), "{said}");

    let fixed = common::cli::describe(&common::cli::succeed(&["doctor", "--fix"], &f.primary));
    assert!(
        fixed.contains("[fixed] core: checkout-unrecorded-clean"),
        "{fixed}"
    );
    assert_ne!(head_log(&f.primary_lib), "", "{fixed}");
    let again = common::cli::describe(&common::cli::run(&["doctor"], &f.primary));
    assert!(!again.contains("checkout-unrecorded-clean"), "{again}");
}

/// An operation of the take-in verbs records the clean, unrecorded checkouts
/// it may move as it starts, as the landing's guard does.
#[test]
fn a_sync_records_a_clean_unrecorded_checkout_it_may_move() {
    let f = fixture();
    let moved = f.move_from_elsewhere("main", "notes.txt", "three\n");
    f.pin_primary(&moved);
    clear_head_log(&f.ww_lib);

    let out = common::cli::describe(&common::cli::succeed(
        &["sync", "--history", "linear"],
        &f.ww,
    ));

    assert!(
        out.contains("rwv sync: recorded as standing at its tip"),
        "the housekeeping is reported:\n{out}"
    );
    assert_ne!(head_log(&f.ww_lib), "", "{out}");
}

/// A checkout set back over the tip an earlier set-aside of its branch was
/// made on: the refusal names that set-aside, and its take-back line, run as
/// printed once the checkout stands on its branch, brings the edit back, so
/// the refused verb runs.
#[test]
fn a_set_back_refusal_names_the_set_aside_and_its_printed_take_back_brings_the_edit_back() {
    let f = fixture();
    commit_file(&f.ww_lib, "u.txt", "a\nm\nm\nm\nb\nm\nm\nm\nc\n", "u");
    let set_back_at = common::git_in(&f.ww_lib, &["rev-parse", "HEAD"]);
    f.move_from_elsewhere("ww/project", "notes.txt", "three\n");
    std::fs::write(f.ww_lib.join("notes.txt"), "first\n").unwrap();
    walk_away_from_a_carry(&f);
    let out = common::cli::run(&set_aside(&f.ww_lib), &f.ww);
    let kept = set_asides(&f.ww_lib);
    assert_eq!(kept.len(), 1, "{}", common::cli::describe(&out));
    common::git_in(&f.ww_lib, &["reset", "-q", "--hard", &set_back_at]);
    f.move_from_elsewhere("ww/project", "u.txt", "A\nm\nm\nm\nb\nm\nm\nm\nc\n");
    std::fs::write(f.ww_lib.join("u.txt"), "a\nm\nm\nm\nb\nm\nm\nm\nc2\n").unwrap();
    walk_away_from_a_carry(&f);

    let out = common::cli::run(&["lock"], &f.ww);
    let said = common::cli::describe(&out);
    common::cli::refused(&out, State::EditsSetBack);
    let take_back = format!("rwv restore-point restore {LIB} {}", kept[0].0);
    assert!(said.contains(&take_back), "{said}");

    let merged = run_printed(&said, "rwv doctor --fix --merge-edited-drift", &f.ww);
    assert!(on_branch(&f.ww_lib), "{}", common::cli::describe(&merged));
    let out = run_printed(&said, &take_back, &f.ww);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(
        read(&f.ww_lib.join("notes.txt")).as_deref(),
        Some("first\n")
    );
    assert_eq!(
        read(&f.ww_lib.join("u.txt")).as_deref(),
        Some(
            "A
m
m
m
b
m
m
m
c2
"
        )
    );

    let out = common::cli::run(&["lock"], &f.ww);
    common::cli::refused(&out, State::EditsDirty);
}

/// The seat's `notes.txt` edited while its branch moved, carried with a
/// conflict and held at its attach while `hold` acts on the branch: the
/// carry stops on the hold `hold` makes.
fn carry_held_by(f: &Fixture, hold: impl FnOnce(&Fixture)) -> String {
    std::fs::write(f.ww_lib.join("notes.txt"), "mine\n").unwrap();
    f.move_with("ww/project", |elsewhere| {
        std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
    });
    let held = held_at(f, &f.ww, &merge(&f.ww_lib), "carry-attaching");
    hold(f);
    common::cli::describe(&held.release())
}

/// The carry's verb run again, as the hold's advice says, attaches and
/// carries the edits onto where the branch now stands.
fn the_same_command_carries_on(f: &Fixture, said: &str, tip: &str) {
    let out = common::cli::run(&merge(&f.ww_lib), &f.ww);
    let again = common::cli::describe(&out);
    assert!(
        !again.contains("rwv explain") && !again.contains("failed"),
        "{again}\nthe stop:\n{said}"
    );
    assert_eq!(
        common::git_in(&f.ww_lib, &["symbolic-ref", "--short", "HEAD"]),
        "ww/project",
        "{again}"
    );
    assert_eq!(
        common::git_in(&f.ww_lib, &["rev-parse", "HEAD"]),
        tip,
        "{again}"
    );
    assert_eq!(
        read(&f.ww_lib.join("notes.txt")).as_deref(),
        Some("resolved\n"),
        "{again}"
    );
}

fn resolve_notes(f: &Fixture) {
    std::fs::write(f.ww_lib.join("notes.txt"), "resolved\n").unwrap();
    common::git_in(&f.ww_lib, &["add", "notes.txt"]);
}

/// A carry whose branch moved again while its conflict stood stops before
/// moving on; once the conflict is resolved, the same command carries on.
#[test]
fn a_carry_held_by_its_branch_moving_again_carries_on_once_resolved() {
    let f = fixture();
    let mut tip = String::new();
    let said = carry_held_by(&f, |f| {
        tip = f.move_with("ww/project", |elsewhere| {
            std::fs::write(elsewhere.join("spare.txt"), "moved again\n").unwrap();
        });
    });
    assert!(said.contains("moved again"), "{said}");
    resolve_notes(&f);
    the_same_command_carries_on(&f, &said, &tip);
}

/// A carry whose branch was deleted while it ran stops; once the branch is
/// created again where the advice says and the conflict is resolved, the
/// same command carries on.
#[test]
fn a_carry_held_by_its_branch_gone_carries_on_once_the_branch_is_back() {
    let f = fixture();
    let mut stood = String::new();
    let said = carry_held_by(&f, |f| {
        stood = common::git_in(&f.primary_lib, &["rev-parse", "ww/project"]);
        common::git_in(
            &f.primary_lib,
            &["update-ref", "-d", "refs/heads/ww/project"],
        );
    });
    assert!(said.contains("no longer exists"), "{said}");
    common::git_in(
        &f.primary_lib,
        &["update-ref", "refs/heads/ww/project", &stood],
    );
    resolve_notes(&f);
    the_same_command_carries_on(&f, &said, &stood);
}

/// A carry whose branch was checked out elsewhere while it ran stops; once
/// the branch is taken out of there and the conflict is resolved, the same
/// command carries on.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_carry_held_by_its_branch_checked_out_elsewhere_carries_on_once_freed() {
    let f = fixture();
    let other = f.scratch.join("holds-the-branch");
    let mut stood = String::new();
    let said = carry_held_by(&f, |f| {
        stood = common::git_in(&f.primary_lib, &["rev-parse", "ww/project"]);
        common::git_in(
            &f.primary_lib,
            &[
                "worktree",
                "add",
                "-q",
                other.to_str().unwrap(),
                "ww/project",
            ],
        );
    });
    assert!(said.contains("is checked out in"), "{said}");
    common::git_in(
        &f.primary_lib,
        &["worktree", "remove", other.to_str().unwrap()],
    );
    resolve_notes(&f);
    the_same_command_carries_on(&f, &said, &stood);
}

/// A carry keeps its checkout on its branch throughout, so while it runs git
/// checks that branch out nowhere else, and the carry ends undisturbed.
#[cfg(feature = "jj-engine")]
#[test]
fn a_carrys_branch_is_checked_out_nowhere_else_while_it_runs() {
    let f = fixture();
    let other = f.scratch.join("holds-the-branch");
    let said = carry_held_by(&f, |f| {
        let added = crate::common::cleared_env::command("git")
            .args(["worktree", "add", "-q"])
            .arg(&other)
            .arg("ww/project")
            .current_dir(&f.primary_lib)
            .output()
            .unwrap();
        let refused = String::from_utf8_lossy(&added.stderr).into_owned();
        assert!(refused.contains("is already used by worktree"), "{refused}");
    });
    assert!(said.contains("notes.txt did not merge"), "{said}");
    assert!(on_branch(&f.ww_lib), "{said}");
    assert!(!other.exists(), "{said}");
}

/// A refresh killed part way, the branch moved again by the operator, and edits
/// typed: whatever writes next brings both moves, leaves the edits, and takes
/// none of the moves' content for one.
#[cfg(feature = "jj-engine")]
#[test]
fn a_second_move_after_a_killed_refresh_ends_in_both_moves_and_only_the_typed_edits() {
    let next: [&[&[&str]]; 3] = [
        &[&["doctor", "--fix"]],
        &[&["land", "--continue"]],
        &[&["abort"], &["land"]],
    ];
    for point in ["store-files", "store-index", "store-marked", "store-refs"] {
        for verbs in next {
            let f = fixture();
            commit_file(&f.ww_lib, "z.txt", "z\n", "z");
            commit_file(&f.ww_lib, "u.txt", "a\nm\nm\nm\nb\n", "u");
            f.move_with("ww/project", |elsewhere| {
                std::fs::write(elsewhere.join("notes.txt"), "three\n").unwrap();
                std::fs::write(elsewhere.join("u.txt"), "a2\nm\nm\nm\nb\n").unwrap();
                std::fs::write(elsewhere.join("z.txt"), "z2\n").unwrap();
            });
            held_landing(&f, point).kill();
            let killed = read(&f.ww_lib.join("z.txt"));
            assert_eq!(killed.as_deref(), Some("z2\n"), "{point}");
            let second = f.move_with("ww/project", |elsewhere| {
                std::fs::write(elsewhere.join("u.txt"), "a2\nm\nm\nm\nb2\n").unwrap();
                std::fs::write(elsewhere.join("z.txt"), "z\n").unwrap();
            });
            std::fs::write(f.ww_lib.join("spare.txt"), "mine\n").unwrap();
            std::fs::write(f.ww_lib.join("new.txt"), "fresh\n").unwrap();

            let mut said = format!("{point}, {verbs:?}:");
            for verb in verbs {
                let out = common::cli::run(verb, &f.ww);
                said.push_str(&common::cli::describe(&out));
                if said.contains("commit --all") {
                    let taken = listing_under(&said, "edits dirty");
                    assert_eq!(taken, ["spare.txt"], "{said}");
                }
            }

            let tip = common::git_in(&f.primary_lib, &["rev-parse", "ww/project"]);
            assert_eq!(tip, second, "{said}");
            let edits = common::git_in(&f.ww_lib, &["status", "--porcelain"]);
            assert_eq!(edits, "M spare.txt\n?? new.txt", "{said}");
            let typed = ["spare.txt", "new.txt"].map(|p| read(&f.ww_lib.join(p)));
            let typed = typed.map(Option::unwrap_or_default);
            assert_eq!(typed, ["mine\n", "fresh\n"], "{said}");
        }
    }
}
