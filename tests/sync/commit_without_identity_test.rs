//! A verb that commits by itself, run in a home that names no identity
//! (`user.useConfigOnly = true`, no name, no email) and in repos whose own
//! config names none: it succeeds, or it refuses before it changes anything
//! and the refusal names what to set. An operation parked half way, a commit
//! made under a guessed identity, or a refusal that names something else is a
//! fault.

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common::{self, cli};

const PROJECT: &str = "app";
const LIB: &str = "local/org/lib";

struct Fixture {
    ws: common::PushWorkspace,
    anonymous_home: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let ws = common::build_workspace(PROJECT, &[(LIB, "owned")]);
    for repo in [ws.workspace.join(LIB), project_of(&ws.workspace)] {
        for key in ["user.name", "user.email"] {
            let _ = common::git()
                .args(["config", "--local", "--unset-all", key])
                .current_dir(&repo)
                .status();
        }
    }
    let anonymous_home = common::tempdir().unwrap();
    std::fs::create_dir_all(anonymous_home.path().join(".config")).unwrap();
    std::fs::write(
        anonymous_home.path().join(".gitconfig"),
        format!(
            "[user]\n\tuseConfigOnly = true\n{}",
            common::test_home::QUIET_GIT
        ),
    )
    .unwrap();
    Fixture { ws, anonymous_home }
}

fn project_of(workspace: &Path) -> PathBuf {
    workspace.join("projects").join(PROJECT)
}

fn commit_file(repo: &Path, name: &str) {
    std::fs::write(repo.join(name), format!("{name}\n")).unwrap();
    common::git_in(repo, &["add", name]);
    common::git_in(repo, &["commit", "-q", "-m", name]);
}

impl Fixture {
    fn root(&self) -> &Path {
        &self.ws.workspace
    }

    fn seat(&self, name: &str) -> PathBuf {
        cli::succeed(
            &["workweave", "create", "--project", PROJECT, name],
            self.root(),
        );
        self.root()
            .parent()
            .unwrap()
            .join(".workweaves")
            .join(format!("{PROJECT}--{name}"))
    }

    fn run_anonymously(&self, args: &[&str], dir: &Path) -> Output {
        let home = self.anonymous_home.path();
        common::rwv()
            .args(args)
            .current_dir(dir)
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .output()
            .unwrap()
    }

    fn judge(&self, args: &[&str], dir: &Path, watched: &[PathBuf]) {
        let snapshot = |repos: &[PathBuf]| -> Vec<(String, String)> {
            repos
                .iter()
                .map(|repo| {
                    (
                        common::git_in(repo, &["rev-parse", "HEAD"]),
                        common::git_in(repo, &["status", "--porcelain"]),
                    )
                })
                .collect()
        };
        let before = snapshot(watched);
        let out = self.run_anonymously(args, dir);
        let said = cli::describe(&out);
        assert!(
            !dir.join(".rwv-op").exists(),
            "`rwv {}` left an operation parked:\n{said}",
            args.join(" ")
        );
        if out.status.success() {
            return;
        }
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("user.name") || stderr.contains("user.email"),
            "`rwv {}` refused without naming the identity to set:\n{said}",
            args.join(" ")
        );
        assert_eq!(
            snapshot(watched),
            before,
            "`rwv {}` refused after changing something:\n{said}",
            args.join(" ")
        );
    }
}

#[test]
fn lock_commit_works_or_refuses_cleanly_without_an_identity() {
    let f = fixture();
    let seat = f.seat("s1");
    commit_file(&seat.join(LIB), "feature.txt");
    f.judge(
        &["lock", "--commit"],
        &seat,
        &[project_of(&seat), seat.join(LIB)],
    );
}

#[test]
fn land_works_or_refuses_cleanly_without_an_identity() {
    let f = fixture();
    let seat = f.seat("s1");
    commit_file(&seat.join(LIB), "feature.txt");
    f.judge(
        &["land"],
        &seat,
        &[project_of(&seat), seat.join(LIB), f.root().join(LIB)],
    );
}

#[test]
fn sync_works_or_refuses_cleanly_without_an_identity() {
    let f = fixture();
    let seat = f.seat("s1");
    commit_file(&seat.join(LIB), "seat.txt");
    commit_file(&f.root().join(LIB), "primary.txt");
    f.judge(&["sync"], &seat, &[project_of(&seat), seat.join(LIB)]);
}

#[test]
fn cherry_pick_works_or_refuses_cleanly_without_an_identity() {
    let f = fixture();
    let root = f.root().to_owned();
    cli::succeed(&["branch", "create", "stable", "--declared"], &root);
    cli::succeed(&["switch", "main"], &root);
    commit_file(&root.join(LIB), "port-me.txt");
    cli::succeed(&["switch", "stable"], &root);
    let seat = f.seat("p");
    f.judge(
        &["cherry-pick", "main"],
        &seat,
        &[project_of(&seat), seat.join(LIB)],
    );
}

#[test]
fn update_commit_works_or_refuses_cleanly_without_an_identity() {
    let f = fixture();
    let lib = f.root().join(LIB);
    commit_file(&lib, "ahead.txt");
    common::git_in(&lib, &["push", "-q", "origin", "main"]);
    common::git_in(&lib, &["reset", "-q", "--hard", "HEAD~1"]);
    f.judge(
        &["update", "--remote", "--commit"],
        f.root(),
        &[project_of(f.root()), lib],
    );
}

#[test]
fn pull_works_or_refuses_cleanly_without_an_identity() {
    let f = fixture();
    common::git_in(project_of(f.root()), &["push", "-q", "origin", "main"]);
    let colleague = f.ws._tmp.path().join("colleague");
    common::git_in(
        f.ws._tmp.path(),
        &[
            "clone",
            "-q",
            &common::file_url(&f.ws.project_bare),
            &colleague.to_string_lossy(),
        ],
    );
    commit_file(&colleague, "colleague.txt");
    common::git_in(&colleague, &["push", "-q", "origin", "main"]);
    f.judge(
        &["pull"],
        f.root(),
        &[project_of(f.root()), f.root().join(LIB)],
    );
}

fn refusal_of(f: &Fixture, args: &[&str], dir: &Path, repo: &Path) -> String {
    let out = f.run_anonymously(args, dir);
    let said = cli::describe(&out);
    assert!(
        !out.status.success(),
        "`rwv {}` succeeded:\n{said}",
        args.join(" ")
    );
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    for want in [
        "config user.name",
        "config user.email",
        &repoweave::path_spelling::printed_path(repo)
            .display()
            .to_string(),
    ] {
        assert!(common::says(&stderr, want), "no `{want}` in:\n{said}");
    }
    assert!(
        !stderr.contains("interrupted"),
        "blames an interruption:\n{said}"
    );
    stderr
}

#[test]
fn lock_commit_refuses_naming_the_repo_and_both_settings() {
    let f = fixture();
    let seat = f.seat("s1");
    commit_file(&seat.join(LIB), "feature.txt");
    refusal_of(&f, &["lock", "--commit"], &seat, &project_of(&seat));
}

#[test]
fn land_refuses_naming_the_repo_and_both_settings() {
    let f = fixture();
    let seat = f.seat("s1");
    commit_file(&seat.join(LIB), "feature.txt");
    refusal_of(&f, &["land"], &seat, &project_of(&seat));
}

#[test]
fn sync_refuses_naming_the_repos_it_replays_in() {
    let f = fixture();
    let seat = f.seat("s1");
    commit_file(&seat.join(LIB), "seat.txt");
    commit_file(&f.root().join(LIB), "primary.txt");
    let said = refusal_of(&f, &["sync"], &seat, &seat.join(LIB));
    assert!(common::names_path(&said, &project_of(&seat)), "{said}");
}

#[test]
fn lock_commit_with_nothing_to_commit_does_not_refuse() {
    let f = fixture();
    let seat = f.seat("s1");
    commit_file(&seat.join(LIB), "feature.txt");
    cli::succeed(&["lock", "--commit"], &seat);
    let out = f.run_anonymously(&["lock", "--commit"], &seat);
    assert!(out.status.success(), "{}", cli::describe(&out));
}

#[test]
fn update_commit_refuses_naming_the_repo_and_both_settings() {
    let f = fixture();
    let lib = f.root().join(LIB);
    commit_file(&lib, "ahead.txt");
    common::git_in(&lib, &["push", "-q", "origin", "main"]);
    common::git_in(&lib, &["reset", "-q", "--hard", "HEAD~1"]);
    refusal_of(
        &f,
        &["update", "--remote", "--commit"],
        f.root(),
        &project_of(f.root()),
    );
}
