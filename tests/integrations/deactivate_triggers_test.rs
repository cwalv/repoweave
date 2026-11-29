//! When the deactivation hook runs, and when it does not.
//!
//! `docs/reference/integrations/index.md` publishes each lifecycle event's
//! effect on the files integrations manage. Two are pinned here from the side
//! that would break them: a workweave's teardown strips nothing, and a project
//! switch leaves the outgoing project's committed files as they are. The strip
//! bodies have their own unit tests next to each integration; disabling an
//! integration is the one event that runs one.

use std::path::{Path, PathBuf};

use crate::common;

fn git_init_with_commit(dir: &Path) {
    common::git_in(dir, &["init", "--initial-branch=main"]);
    common::git_in(dir, &["config", "user.email", "test@test.com"]);
    common::git_in(dir, &["config", "user.name", "Test"]);
    common::git_in(dir, &["add", "-A"]);
    common::git_in(dir, &["commit", "-m", "init"]);
}

/// A primary weave with one Rust member and an authored, committed project.
fn weave(root: &Path) -> PathBuf {
    weave_of(root, true)
}

/// A primary weave with one member, a Rust crate where `rust`, and an
/// authored, committed project.
fn weave_of(root: &Path, rust: bool) -> PathBuf {
    let ws = root.join("ws");
    std::fs::create_dir_all(ws.join("projects/app")).unwrap();

    let member = ws.join("github/acme/lib");
    std::fs::create_dir_all(member.join("src")).unwrap();
    match rust {
        true => {
            std::fs::write(
                member.join("Cargo.toml"),
                "[package]\nname = \"lib\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            )
            .unwrap();
            std::fs::write(member.join("src/lib.rs"), "").unwrap();
        }
        false => std::fs::write(member.join("README"), "lib\n").unwrap(),
    }
    git_init_with_commit(&member);

    std::fs::write(
        ws.join("projects/app/rwv.toml"),
        "[repositories.\"github/acme/lib\"]\ntype = \"git\"\nurl = \"https://github.com/acme/lib.git\"\nbranch = \"main\"\nrole = \"owned\"\n",
    )
    .unwrap();
    git_init_with_commit(&ws.join("projects/app"));
    common::record_trunk(&ws.join("projects/app"));
    std::fs::write(ws.join(".rwv-active"), "app\n").unwrap();

    let ctx = repoweave::workspace::WorkspaceContext::resolve_invocation(&ws, None).unwrap();
    repoweave::activate::activate_intent_with_options(
        &repoweave::manifest::ProjectName::new("app").unwrap(),
        &ctx,
        repoweave::activate::ActivateOptions {
            no_materialize: true,
            ..Default::default()
        },
    )
    .expect("intent activation should author the managed files");
    common::git_in(ws.join("projects/app"), &["add", "-A"]);
    common::git_in(ws.join("projects/app"), &["commit", "-m", "authored"]);
    ws
}

/// A workweave's teardown leaves the files rwv manages in its project checkout
/// as rwv wrote them: stripping them there would be an edit of rwv's own to a
/// checkout about to go, which the removal keeps as a restore point as if it
/// were the operator's.
#[test]
fn deleting_a_clean_workweave_strips_nothing_and_keeps_no_restore_point() {
    let tmp = common::tempdir().unwrap();
    let ws = weave_of(tmp.path(), false);

    let out = common::rwv()
        .args(["workweave", "create", "--project", "app", "agent-1"])
        .current_dir(&ws)
        .output()
        .expect("rwv should run");
    assert!(
        out.status.success(),
        "fixture: workweave create failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ww = tmp.path().join(".workweaves/app--agent-1");
    assert!(
        ww.join("projects/app/app.code-workspace").is_file(),
        "fixture: the workweave should carry the managed file"
    );

    let out = common::rwv()
        .args(["workweave", "delete", "--project", "app", "agent-1"])
        .current_dir(&ws)
        .output()
        .expect("rwv should run");
    let report = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "the delete should succeed:\n{report}");
    assert!(!ww.exists(), "the workweave should be gone:\n{report}");
    assert!(
        !report.contains("restore point"),
        "a clean workweave's teardown kept a restore point:\n{report}"
    );

    let listed = common::rwv()
        .args(["restore-point", "list"])
        .current_dir(&ws)
        .output()
        .expect("rwv should run");
    assert!(
        String::from_utf8_lossy(&listed.stdout).contains("no restore points"),
        "{}",
        String::from_utf8_lossy(&listed.stdout)
    );
}

/// Selection is not deactivation. A project that is merely no longer the
/// selected one keeps the ecosystem files committed in its own repo; only its
/// weave-root surfacing goes.
///
/// This is a prohibition, and the thing it prohibits is not hypothetical: the
/// hook strips a project directory's committed content, so aiming it at a
/// project switch converts the outgoing project's managed file into a
/// hand-held one and leaves its repo dirty.
#[test]
fn switching_projects_leaves_the_outgoing_project_intact() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());

    // A second project, sharing the member so both have Rust work to manage.
    std::fs::create_dir_all(ws.join("projects/other")).unwrap();
    std::fs::write(
        ws.join("projects/other/rwv.toml"),
        "[repositories.\"github/acme/lib\"]\ntype = \"git\"\nurl = \"https://github.com/acme/lib.git\"\nbranch = \"main\"\nrole = \"owned\"\n",
    )
    .unwrap();
    git_init_with_commit(&ws.join("projects/other"));
    common::record_trunk(&ws.join("projects/other"));

    let outgoing = ws.join("projects/app");
    let before = std::fs::read_to_string(outgoing.join("Cargo.toml")).unwrap();

    let out = common::rwv()
        .args(["activate", "other", "--no-materialize"])
        .current_dir(&ws)
        .output()
        .expect("rwv should run");
    let report = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "activate should succeed:\n{report}");

    assert_eq!(
        std::fs::read_to_string(outgoing.join("Cargo.toml")).unwrap(),
        before,
        "activating another project must not rewrite the outgoing project's \
         committed manifest:\n{report}"
    );
    assert!(
        outgoing.join("app.code-workspace").is_file(),
        "activating another project must not delete the outgoing project's \
         committed workspace file:\n{report}"
    );

    // The repo it belongs to is the surface an operator would notice this on.
    let status = common::git()
        .args(["status", "--porcelain"])
        .current_dir(&outgoing)
        .output()
        .expect("git should run");
    assert!(
        String::from_utf8_lossy(&status.stdout).trim().is_empty(),
        "a project switch left the outgoing project's repo dirty:\n{}\n{report}",
        String::from_utf8_lossy(&status.stdout)
    );

    // What DOES go is the weave-root surfacing, which is the framework's job.
    assert!(
        !ws.join("app.code-workspace").exists(),
        "the outgoing project's weave-root surfacing should not survive the switch"
    );
}
