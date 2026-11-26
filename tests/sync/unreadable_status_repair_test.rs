//! A checkout removal that cannot read the checkout's status.

use std::path::{Path, PathBuf};

use crate::common;

use repoweave::refusal::RefusalKind;

const PROJECT: &str = "app";
const LIB: &str = "local/owner/lib";
const EXTRA: &str = "local/owner/extra";

fn upstream_repo(upstream: &Path, name: &str) -> PathBuf {
    let repo = upstream.join("owner").join(name);
    std::fs::create_dir_all(&repo).unwrap();
    common::git_in(&repo, &["init", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "init\n").unwrap();
    common::git_in(&repo, &["add", "."]);
    common::git_in(&repo, &["commit", "-m", "initial"]);
    repo
}

/// A primary weave of one project naming `lib`, with `extra` added and
/// committed; returns the weave, its root, and `extra`'s url.
fn weave_with_extra() -> (tempfile::TempDir, PathBuf) {
    let tmp = common::tempdir().unwrap();
    let root = tmp.path().join("ws");
    std::fs::create_dir_all(root.join("projects")).unwrap();
    let upstream = tmp.path().join("upstream");
    let lib = upstream_repo(&upstream, "lib");
    let extra = upstream_repo(&upstream, "extra");
    let lib_clone = common::under(&root, LIB);
    common::git_in(
        tmp.path(),
        &[
            "clone",
            &common::file_url(&lib),
            &lib_clone.to_string_lossy(),
        ],
    );
    let project = root.join("projects").join(PROJECT);
    std::fs::create_dir_all(&project).unwrap();
    common::git_in(&project, &["init", "-b", "main"]);
    common::record_trunk(&project);
    common::set_up_lock_driver(&project);
    std::fs::write(project.join(".gitignore"), "*.code-workspace\ngita/\n").unwrap();
    std::fs::write(
        project.join("rwv.toml"),
        format!(
            "[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \"{}\"\nbranch = \"main\"\nrole = \"owned\"\n",
            common::file_url(&lib)
        ),
    )
    .unwrap();
    std::fs::write(root.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    common::pin_every_member(&root);
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["commit", "-m", "initial"]);

    common::cli::succeed(
        &[
            "member",
            "add",
            &common::file_url(&extra),
            "--role",
            "owned",
        ],
        &root,
    );
    common::cli::succeed(&["lock"], &root);
    common::git_in(&project, &["add", "rwv.toml", "rwv.lock"]);
    common::commit_staged(&project, "add extra");
    (tmp, root)
}

/// `rwv member remove --delete` in a seat whose checkout of the member has an
/// index git cannot read fails closed with `unreadable-status` rather than
/// deleting over state it could not see, and leaves the manifest as it was.
/// Repairing the index as the page directs (`git status` names the fault) has
/// to let the same command delete the checkout; a command that stayed refused
/// would leave the member unremovable for good.
#[test]
fn a_checkouts_unreadable_status_is_cleared_by_repairing_it_and_running_the_verb_again() {
    let (_tmp, root) = weave_with_extra();
    common::cli::succeed(&["workweave", "create", "--project", PROJECT, "s1"], &root);
    let s1 = root
        .parent()
        .unwrap()
        .join(".workweaves")
        .join(format!("{PROJECT}--s1"));
    let checkout = common::under(&s1, EXTRA);
    let manifest = s1.join("projects").join(PROJECT).join("rwv.toml");

    let gitdir = common::git_in(&checkout, &["rev-parse", "--absolute-git-dir"]);
    let index = Path::new(&gitdir).join("index");
    std::fs::write(&index, "not an index").unwrap();
    let status = common::git()
        .args(["status"])
        .current_dir(&checkout)
        .output()
        .unwrap();
    assert!(!status.status.success(), "git cannot read the index either");

    let remove = ["member", "remove", EXTRA, "--delete"];
    let out = common::cli::run(&remove, &s1);
    let text = common::cli::refused(&out, RefusalKind::UnreadableStatus);
    assert!(text.contains(EXTRA), "{text}");
    assert!(checkout.is_dir(), "a refused delete leaves the checkout");
    assert!(std::fs::read_to_string(&manifest).unwrap().contains(EXTRA));

    std::fs::remove_file(&index).unwrap();
    common::git_in(&checkout, &["reset", "-q"]);
    common::git_in(&checkout, &["status"]);

    common::cli::succeed(&remove, &s1);
    assert!(!checkout.exists());
    assert!(!std::fs::read_to_string(&manifest).unwrap().contains(EXTRA));
}
