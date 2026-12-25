//! Retiring a seat writes nothing in a member that holds nothing to keep:
//! `workweave delete` and `land --retire` create no object in a clean
//! member's store but what the operation log keeps of the retire itself, and a
//! member holding work still gets its restore point.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;

const PROJECT: &str = "app";
const LIB: &str = "local/owner/lib";
const EXTRA: &str = "local/owner/extra";

struct Weave {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    upstream: PathBuf,
}

impl Weave {
    fn url(&self, name: &str) -> String {
        common::file_url(self.upstream.join(name))
    }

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
}

fn project_dir(workspace: &Path) -> PathBuf {
    workspace.join("projects").join(PROJECT)
}

fn upstream_repo(upstream: &Path, name: &str) {
    let repo = upstream.join(name);
    std::fs::create_dir_all(&repo).unwrap();
    common::git_in(&repo, &["init", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "init\n").unwrap();
    common::git_in(&repo, &["add", "."]);
    common::git_in(&repo, &["commit", "-m", "initial"]);
}

fn run(dir: &Path, args: &[&str]) -> Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

fn succeed(dir: &Path, args: &[&str]) {
    let out = run(dir, args);
    assert!(
        out.status.success(),
        "rwv {args:?} in {} failed:\nstdout:\n{}\nstderr:\n{}",
        dir.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn commit_all(workspace: &Path, message: &str) {
    let project = project_dir(workspace);
    common::git_in(&project, &["add", "rwv.toml", "rwv.lock"]);
    if !common::git_in(&project, &["status", "--porcelain", "--untracked-files=no"]).is_empty() {
        common::commit_staged(&project, message);
    }
}

/// A primary weave whose project names `lib` and `extra`, both owned.
fn weave() -> Weave {
    let tmp = common::tempdir().unwrap();
    let root = tmp.path().join("ws");
    std::fs::create_dir_all(root.join("projects")).unwrap();
    let upstream = tmp.path().join("upstream").join("owner");
    for name in ["lib", "extra", "added"] {
        upstream_repo(&upstream, name);
    }
    common::git_in(
        tmp.path(),
        &[
            "clone",
            &common::file_url(upstream.join("lib")),
            &common::under(&root, LIB).to_string_lossy(),
        ],
    );
    let project = project_dir(&root);
    std::fs::create_dir_all(&project).unwrap();
    common::git_in(&project, &["init", "-b", "main"]);
    common::record_trunk(&project);
    common::set_up_lock_driver(&project);
    std::fs::write(project.join(".gitignore"), "*.code-workspace\ngita/\n").unwrap();
    std::fs::write(
        project.join("rwv.toml"),
        format!(
            "history = \"linear\"\n[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \"{}\"\nbranch = \"main\"\nrole = \"owned\"\n",
            common::file_url(upstream.join("lib"))
        ),
    )
    .unwrap();
    std::fs::write(root.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    common::pin_every_member(&root);
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["commit", "-m", "initial"]);
    let weave = Weave {
        _tmp: tmp,
        root,
        upstream,
    };
    succeed(
        &weave.root,
        &["member", "add", &weave.url("extra"), "--role", "owned"],
    );
    succeed(&weave.root, &["lock"]);
    commit_all(&weave.root, "add extra");
    weave
}

/// Every object in `store`, reached or not.
fn objects(store: &Path) -> BTreeSet<String> {
    let all = "--batch-check=%(objectname)";
    let listed = common::git_in(store, &["cat-file", "--batch-all-objects", all]);
    listed.lines().map(str::to_owned).collect()
}

/// The objects made in `store` since it held `before`, without each commit that
/// says which entry of the operation log it keeps, and what that commit alone
/// holds.
fn made(root: &Path, store: &Path, before: &BTreeSet<String>) -> BTreeSet<String> {
    let mut made: BTreeSet<String> = objects(store).difference(before).cloned().collect();
    let log = std::fs::read_dir(root.join(".rwv/log"));
    let entries = log.into_iter().flatten().map(|file| file.unwrap().path());
    let says: Vec<String> = entries
        .filter(|file| file.extension().is_some_and(|ext| ext == "json"))
        .map(|file| format!("rwv log entry {}", file.file_stem().unwrap().display()))
        .collect();
    for object in made.clone() {
        if common::git_in(store, &["cat-file", "-t", &object]).trim() != "commit" {
            continue;
        }
        let subject = common::git_in(store, &["log", "-1", "--format=%s", &object]);
        if says.iter().any(|says| says == subject.trim()) {
            let tree = common::git_in(store, &["rev-parse", &format!("{object}^{{tree}}")]);
            made.remove(&object);
            made.remove(tree.trim());
        }
    }
    made
}

fn backups(store: &Path) -> String {
    common::git_in(store, &["for-each-ref", "refs/rwv/backup"])
}

#[test]
fn delete_of_a_clean_seat_creates_no_object_in_any_member() {
    let weave = weave();
    weave.seat("s1");
    let stores = [
        common::under(&weave.root, LIB),
        common::under(&weave.root, EXTRA),
    ];
    let before = stores.clone().map(|s| objects(&s));

    succeed(
        &weave.root,
        &["workweave", "delete", "--project", PROJECT, "s1"],
    );

    for (store, before) in stores.iter().zip(&before) {
        assert_eq!(made(&weave.root, store, before), BTreeSet::new());
        assert_eq!(backups(store), "");
    }
}

#[test]
fn retire_of_a_clean_seat_creates_no_object_in_any_member() {
    let weave = weave();
    let s1 = weave.seat("s1");
    let stores = [
        common::under(&weave.root, LIB),
        common::under(&weave.root, EXTRA),
    ];
    let before = stores.clone().map(|s| objects(&s));

    succeed(&s1, &["land", "--retire"]);

    for (store, before) in stores.iter().zip(&before) {
        assert_eq!(made(&weave.root, store, before), BTreeSet::new());
        assert_eq!(backups(store), "");
    }
}

#[test]
fn delete_keeps_a_restore_point_only_for_the_member_holding_work() {
    let weave = weave();
    let s1 = weave.seat("s1");
    std::fs::write(common::under(&s1, LIB).join("work.txt"), "mine\n").unwrap();
    let lib = common::under(&weave.root, LIB);
    let extra = common::under(&weave.root, EXTRA);
    let extra_before = objects(&extra);

    succeed(
        &weave.root,
        &[
            "workweave",
            "delete",
            "--project",
            PROJECT,
            "s1",
            "--discard-uncommitted",
        ],
    );

    assert_eq!(backups(&lib).lines().count(), 1, "{}", backups(&lib));
    assert_eq!(backups(&extra), "");
    assert_eq!(made(&weave.root, &extra, &extra_before), BTreeSet::new());
}
