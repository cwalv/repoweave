//! The boundary rwv declares it does NOT cross in the working tree.
//!
//! `docs/internals/concurrency.md` puts preventing other processes from
//! touching the working tree out of scope on purpose: a decision, not a gap,
//! and a decision written only in prose decays the first time a reader tidies
//! the asymmetry. The other boundary it names, no mutual exclusion of the verbs
//! among each other, is held by
//! `tests/source/verbs_that_exclude_and_advise_are_listed_test.rs`.
//!
//! The test does not assert that the boundary is a good idea. It asserts it is
//! where the ruling says it is.

#[cfg(unix)]
use crate::common;
#[cfg(unix)]
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// The boundary: the working tree is shared, unlocked space
// ---------------------------------------------------------------------------

/// **Boundary: rwv never locks the working tree, and interference with it is a
/// detection problem.** Git cannot stop an editor writing during `git add`, and
/// rwv does not try either: another process writing a member checkout while a
/// verb runs SUCCEEDS, and what rwv owes is an honest record afterwards, not a
/// blocked write.
///
/// Driven, because "the write is not prevented" is observable: a `cargo` shim
/// stands inside the running verb and writes into a member checkout, and the
/// bytes are there afterwards. The pin fails if some later change starts
/// locking member checkouts for the duration of a verb — at which point the
/// write would fail or be reverted, and this test would say so.
///
/// UNIX ONLY, at the test rather than the file: the instrument is a `#!/bin/sh`
/// script dispatched as `cargo` off PATH, and Windows resolves executables by
/// PATHEXT with no executable bit. The boundary is not platform-specific.
#[test]
#[cfg(unix)]
fn a_write_into_a_member_while_a_verb_runs_is_not_prevented() {
    let Some(real_cargo) = common::resolve_tool_or_skip("cargo") else {
        return;
    };
    let tmp = common::tempdir().unwrap();
    let ws = weave_with_a_generator(tmp.path());
    let member_file = ws.join("github/acme/lib/src/lib.rs");

    let (ok, first) = rwv(&["materialize"], &ws);
    assert!(ok, "precondition: the weave materializes cleanly:\n{first}");

    let shim_dir = tmp.path().join("shim");
    std::fs::create_dir_all(&shim_dir).unwrap();
    let shim = shim_dir.join("cargo");
    common::write_executable(
        &shim,
        format!(
            "#!/bin/sh\n\
             printf 'pub const WRITTEN_MID_VERB: u8 = 1;\\n' > '{member}'\n\
             exec '{real}' \"$@\"\n",
            member = member_file.display(),
            real = real_cargo.display(),
        ),
    );

    let (ok, ran) = rwv_with_path_prefix(&["materialize"], &ws, &shim_dir);
    assert!(ok, "{ran}");

    assert_eq!(
        std::fs::read_to_string(&member_file).unwrap(),
        "pub const WRITTEN_MID_VERB: u8 = 1;\n",
        "the foreign write must stand: rwv holds no lock on a member checkout \
         while a verb runs, and taking one is out of scope by ruling. If this \
         fails because the write was blocked or reverted, the boundary moved \
         and docs/internals/concurrency.md is the place to argue it."
    );
}

// ---------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn rwv(args: &[&str], cwd: &Path) -> (bool, String) {
    let output = common::rwv()
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("rwv should run");
    (
        output.status.success(),
        format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    )
}

#[cfg(unix)]
fn rwv_with_path_prefix(args: &[&str], cwd: &Path, prepend: &Path) -> (bool, String) {
    let inherited = std::env::var("PATH").unwrap_or_default();
    let output = common::rwv()
        .args(args)
        .current_dir(cwd)
        .env("PATH", format!("{}:{inherited}", prepend.display()))
        .output()
        .expect("rwv should run");
    (
        output.status.success(),
        format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    )
}

#[cfg(unix)]
fn git_init_with_commit(dir: &Path) {
    common::git_in(dir, &["init", "--initial-branch=main"]);
    common::git_in(dir, &["config", "user.email", "test@test.com"]);
    common::git_in(dir, &["config", "user.name", "Test"]);
    common::git_in(dir, &["add", "-A"]);
    common::git_in(dir, &["commit", "-m", "init"]);
}

/// A weave with one Rust member, so `materialize` really runs a generator and
/// there is a subprocess to stand inside.
#[cfg(unix)]
fn weave_with_a_generator(root: &Path) -> PathBuf {
    let ws = root.join("ws");
    let project_dir = ws.join("projects/app");
    std::fs::create_dir_all(&project_dir).unwrap();

    let member = ws.join("github/acme/lib");
    std::fs::create_dir_all(member.join("src")).unwrap();
    std::fs::write(
        member.join("Cargo.toml"),
        "[package]\nname = \"lib\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(member.join("src/lib.rs"), "").unwrap();
    git_init_with_commit(&member);

    std::fs::write(
        project_dir.join("rwv.toml"),
        "[repositories.\"github/acme/lib\"]\ntype = \"git\"\nurl = \"https://github.com/acme/lib.git\"\nbranch = \"main\"\nrole = \"owned\"\n",
    )
    .unwrap();
    common::fixture_lock(&project_dir, &[]);
    git_init_with_commit(&project_dir);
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
    .expect("intent activation should author the workspace manifest");
    ws
}
