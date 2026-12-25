//! A relock whose commit the project repo refuses. At op start the op does not
//! begin: the refusal carries the cause, and the project repo's index and work
//! tree are left as the op found them. In Phase 3 the op parks, and it resumes
//! once the cause is gone.

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;

const PROJECT: &str = "app";
const LIB: &str = "local/owner/lib";
const HOOK_TEXT: &str = "refused-by-the-fixture-hook";

struct Weave {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    hooks: PathBuf,
}

fn project_dir(workspace: &Path) -> PathBuf {
    workspace.join("projects").join(PROJECT)
}

fn run(dir: &Path, args: &[&str]) -> Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

fn succeed(dir: &Path, args: &[&str]) -> String {
    let out = run(dir, args);
    assert!(
        out.status.success(),
        "rwv {args:?} in {} failed:\nstdout:\n{}\nstderr:\n{}",
        dir.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A primary weave whose project names one owned member. The project repo's
/// hooks directory is wired up empty; [`Weave::refuse_commits`] fills it.
fn weave() -> Weave {
    let tmp = common::tempdir().unwrap();
    let root = tmp.path().join("ws");
    std::fs::create_dir_all(root.join("projects")).unwrap();
    let upstream = tmp.path().join("upstream").join("lib");
    std::fs::create_dir_all(&upstream).unwrap();
    common::git_in(&upstream, &["init", "-b", "main"]);
    std::fs::write(upstream.join("README.md"), "init\n").unwrap();
    common::git_in(&upstream, &["add", "."]);
    common::git_in(&upstream, &["commit", "-m", "initial"]);
    common::git_in(
        tmp.path(),
        &[
            &["clone"],
            &common::VERBATIM[..],
            &[
                &common::file_url(&upstream),
                &common::under(&root, LIB).to_string_lossy(),
            ],
        ]
        .concat(),
    );

    let project = project_dir(&root);
    std::fs::create_dir_all(&project).unwrap();
    common::git_in(&project, &["init", "-b", "main"]);
    common::git_in(&project, &["config", "core.autocrlf", "false"]);
    common::git_in(&project, &["config", "core.eol", "lf"]);
    common::set_up_lock_driver(&project);
    std::fs::write(project.join(".gitignore"), "*.code-workspace\ngita/\n").unwrap();
    std::fs::write(
        project.join("rwv.toml"),
        format!(
            "[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \"{}\"\nbranch = \"main\"\nrole = \"owned\"\n",
            common::file_url(&upstream)
        ),
    )
    .unwrap();
    std::fs::write(root.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    common::record_trunk(&project);
    common::pin_every_member(&root);
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["commit", "-m", "initial"]);

    let hooks = tmp.path().join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    common::git_in(
        &project,
        &["config", "core.hooksPath", &hooks.to_string_lossy()],
    );
    Weave {
        _tmp: tmp,
        root,
        hooks,
    }
}

impl Weave {
    fn seat(&self, name: &str) -> PathBuf {
        succeed(
            &self.root,
            &["workweave", "create", "--project", PROJECT, name],
        );
        self.root
            .parent()
            .unwrap()
            .join(".workweaves")
            .join(format!("{PROJECT}--{name}"))
    }

    fn refuse_commits(&self) {
        let hook = self.hooks.join("commit-msg");
        common::write_executable(&hook, format!("#!/bin/sh\necho {HOOK_TEXT} >&2\nexit 1\n"));
    }

    fn accept_commits(&self) {
        std::fs::remove_file(self.hooks.join("commit-msg")).unwrap();
    }
}

fn commit_file(repo: &Path, name: &str) {
    std::fs::write(repo.join(name), format!("{name}\n")).unwrap();
    common::git_in(repo, &["add", name]);
    common::git_in(repo, &["commit", "-m", name]);
}

fn head(repo: &Path) -> String {
    common::git_in(repo, &["rev-parse", "HEAD"])
}

/// The seat declares the member on another branch and holds no work of its
/// own there, so the landing moves the member to that branch's tip and
/// Phase 3 must commit a lock pinning it.
fn park_in_relock(weave: &Weave) -> PathBuf {
    let s1 = weave.seat("s1");
    let lib = common::under(&weave.root, LIB);
    common::git_in(&lib, &["branch", "dev"]);
    common::git_in(&lib, &["switch", "-q", "dev"]);
    commit_file(&lib, "dev.txt");
    common::git_in(&lib, &["switch", "-q", "main"]);
    succeed(&s1, &["member", "set-branch", LIB, "dev"]);
    weave.refuse_commits();

    let out = run(
        &s1,
        &["land", "--history", "linear", "--allow-member-change", LIB],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "the relock must park the op:\n{stderr}"
    );
    assert!(stderr.contains(HOOK_TEXT), "{stderr}");
    assert!(
        s1.join(".rwv-op").exists(),
        "a Phase 3 refusal parks the op:\n{stderr}"
    );
    assert_eq!(
        common::git_in(project_dir(&s1), &["diff", "--cached", "--name-only"]),
        "",
        "a refused lock commit must not leave rwv.lock staged"
    );
    s1
}

#[test]
fn a_refused_phase3_relock_parks_and_resumes() {
    let weave = weave();
    let s1 = park_in_relock(&weave);

    weave.accept_commits();
    succeed(&s1, &["land", "--continue"]);
    let lib_tip = head(&common::under(&s1, LIB));
    let lock = std::fs::read_to_string(project_dir(&s1).join("rwv.lock")).unwrap();
    assert!(lock.contains(&lib_tip), "{lock}");
    assert_eq!(
        common::git_in(project_dir(&s1), &["status", "--porcelain"]),
        ""
    );
}

#[test]
fn abort_after_a_refused_phase3_relock_leaves_no_staged_lock() {
    let weave = weave();
    let s1 = park_in_relock(&weave);

    succeed(&s1, &["abort"]);
    assert_eq!(
        common::git_in(project_dir(&s1), &["diff", "--cached", "--name-only"]),
        "",
        "abort must not leave rwv.lock staged"
    );
}

/// A landing killed after its relock is written and before it is committed,
/// then an edit to rwv.lock made by hand: abort puts the relock back and
/// keeps the hand edit in the restore point it names, so no version is lost.
#[test]
fn an_edit_to_an_uncommitted_relock_is_kept_in_the_backup_abort_names() {
    let weave = weave();
    let s1 = weave.seat("s1");
    let lib = common::under(&weave.root, LIB);
    common::git_in(&lib, &["branch", "dev"]);
    common::git_in(&lib, &["switch", "-q", "dev"]);
    commit_file(&lib, "dev.txt");
    common::git_in(&lib, &["switch", "-q", "main"]);
    succeed(&s1, &["member", "set-branch", LIB, "dev"]);
    let project = project_dir(&s1);
    let committed = std::fs::read_to_string(project.join("rwv.lock")).unwrap();
    let pause = s1.parent().unwrap().join("pause-commit-marked");
    let mut land = common::rwv_std();
    land.args(["land", "--history", "linear", "--allow-member-change", LIB])
        .current_dir(&s1);
    let once_it_is_written = match common::ENGINE {
        "jj" => {
            land.env("RWV_TEST_PAUSE_IN", &project);
            "store-noted"
        }
        _ => "commit-marked",
    };
    common::pause::Paused::spawn(land, once_it_is_written, &pause)
        .expect("the landing reaches its relock commit")
        .kill();
    let written = std::fs::read_to_string(project.join("rwv.lock")).unwrap();
    assert_ne!(written, committed, "the kill came after the relock");
    let head = common::git_in(&project, &["show", "HEAD:rwv.lock"]);
    assert_eq!(head, committed.trim_end(), "and before its commit");
    let edited = format!("{}\n", committed.trim_end()).replace('{', "{ ");
    // raw lock bytes: a hand edit made after the kill, not a lock the builder composes
    std::fs::write(project.join("rwv.lock"), &edited).unwrap();

    let said = succeed(&s1, &["abort"]);

    assert!(said.contains("kept as restore point"), "{said}");
    let backup = said
        .split("kept as restore point ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .expect("the restore point is named");
    let kept = common::git_in(
        &project,
        &["show", &format!("refs/rwv/backup/{backup}:rwv.lock")],
    );
    assert_eq!(
        kept,
        edited.replace("\r\n", "\n").trim_end(),
        "the hand edit is in the restore point, as git stores it"
    );
    assert_eq!(
        common::git_in(&project, &["diff", "--cached", "--name-only"]),
        "",
        "the relock is not left staged"
    );
}
