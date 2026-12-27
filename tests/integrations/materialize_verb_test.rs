//! `rwv materialize` — activation's install half, with no claim on selection.
//!
//! The verb exists because activation conflates two operations that have
//! different scopes. Selection needs a primary and can only ever name one
//! project; materialization is meaningful wherever the project identity is
//! already fixed. These tests pin the seam: the verb runs where `rwv activate`
//! is refused, it leaves selection state alone in both checkout kinds, and it
//! refuses — naming the verb that would fix it — where there is no project to
//! materialize.
//!
//! Driven through the shipped binary: the whole claim is about which verb is
//! valid in which checkout, which is a property of dispatch and workspace
//! resolution rather than of any one function.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::common;

fn git_init_with_commit(dir: &Path) {
    common::git_in(dir, &["init", "--initial-branch=main"]);
    common::git_in(dir, &["config", "user.email", "test@test.com"]);
    common::git_in(dir, &["config", "user.name", "Test"]);
    common::git_in(dir, &["add", "-A"]);
    common::git_in(dir, &["commit", "-m", "init"]);
}

#[cfg_attr(
    not(unix),
    expect(dead_code, reason = "only the unix stand-in tests read the tempdir")
)]
struct Fixture {
    tmp: tempfile::TempDir,
    ws: PathBuf,
    ww: PathBuf,
}

impl Fixture {
    /// A path beside the weave rather than inside it, for fixture apparatus
    /// that must not read as workspace content.
    #[cfg(unix)]
    fn beside_the_weave(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn rwv(&self, args: &[&str], cwd: &Path) -> (bool, String) {
        self.rwv_with_path(args, cwd, None)
    }

    /// `Some(path)` replaces the child's whole `PATH`, so which tools the run
    /// can reach is the caller's decision rather than the machine's; `None`
    /// inherits.
    fn rwv_with_path(&self, args: &[&str], cwd: &Path, path: Option<&OsStr>) -> (bool, String) {
        let mut cmd = common::rwv();
        cmd.args(args).current_dir(cwd);
        if let Some(path) = path {
            cmd.env("PATH", path);
        }
        let output = cmd.output().expect("rwv should run");
        (
            output.status.success(),
            format!(
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        )
    }
}

/// The `version = "x.y.z"` line of the `pinnable` package in a `Cargo.lock`.
fn locked_pinnable_version(lock_text: &str) -> Option<String> {
    let mut lines = lock_text.lines();
    while let Some(line) = lines.next() {
        if line.trim() == r#"name = "pinnable""# {
            return lines
                .next()
                .and_then(|v| v.trim().strip_prefix(r#"version = ""#).map(str::to_string))
                .and_then(|v| v.strip_suffix('"').map(str::to_string));
        }
    }
    None
}

/// A primary weave with one Rust member and a workweave forked off it.
///
/// The project repo gitignores the lock, so the workweave's worktree arrives
/// without one — which is what makes "the hook produced this" observable.
///
/// **Primary's active project is deliberately not the workweave's.** A fixture
/// where the two agree cannot tell "left the pointer alone" from "rewrote the
/// pointer with the value it already held", and the second is a selection this
/// verb is not allowed to make.
///
/// The member depends on a package the local source offers twice, so the lock
/// this fixture produces holds a resolve that a re-resolve would move. Content
/// that cannot move cannot tell apart the two exits out of drift.
fn fixture() -> Fixture {
    let tmp = common::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let ws = root.join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    common::write_local_crate_source(&root.join("crate-source"), &ws, &["0.1.0", "0.1.1"]);

    let server = ws.join("github/acme/server");
    std::fs::create_dir_all(server.join("src")).unwrap();
    std::fs::write(
        server.join("Cargo.toml"),
        "[package]\nname = \"server\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\npinnable = \"0.1\"\n",
    )
    .unwrap();
    std::fs::write(server.join("src/lib.rs"), "").unwrap();
    git_init_with_commit(&server);

    let project_dir = ws.join("projects/app");
    std::fs::create_dir_all(&project_dir).unwrap();
    std::fs::write(
        project_dir.join("rwv.toml"),
        "[repositories.\"github/acme/server\"]\ntype = \"git\"\nurl = \"https://github.com/acme/server.git\"\nbranch = \"main\"\nrole = \"owned\"\n",
    )
    .unwrap();
    std::fs::write(project_dir.join(".gitignore"), "/Cargo.lock\n").unwrap();
    git_init_with_commit(&project_dir);
    std::fs::write(ws.join(".rwv-active"), "app\n").unwrap();

    // Author the managed files without materializing: the lock the tests look
    // for cannot be left over from the fixture's own setup.
    let ctx = repoweave::workspace::WorkspaceContext::resolve_invocation(&ws, None).unwrap();
    repoweave::activate::activate_intent_with_options(
        &repoweave::manifest::ProjectName::new("app").unwrap(),
        &ctx,
        repoweave::activate::ActivateOptions {
            no_materialize: true,
            ..Default::default()
        },
    )
    .expect("intent activation should succeed");
    assert!(
        !project_dir.join("Cargo.lock").exists(),
        "fixture: the setup must not leave a lock behind"
    );
    common::git_in(&project_dir, &["add", "-A"]);
    common::git_in(&project_dir, &["commit", "-m", "activate"]);
    common::record_trunk(&project_dir);

    // A second project, and it is the one primary selects: the pointer's value
    // is now something a stray selection would visibly change.
    let other_dir = ws.join("projects/other");
    std::fs::create_dir_all(&other_dir).unwrap();
    std::fs::write(other_dir.join("rwv.toml"), "[repositories]\n").unwrap();
    git_init_with_commit(&other_dir);
    std::fs::write(ws.join(".rwv-active"), "other\n").unwrap();

    let weaveroot = root.join(".workweaves");
    std::fs::create_dir_all(&weaveroot).unwrap();
    let out = common::rwv()
        .args([
            "workweave",
            "create",
            "--project",
            "app",
            "agent-1",
            "--no-materialize",
        ])
        .current_dir(&ws)
        .output()
        .expect("rwv should run");
    assert!(
        out.status.success(),
        "fixture: workweave create failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let ww = weaveroot.join("app--agent-1");
    common::write_local_crate_source(&root.join("crate-source"), &ww, &["0.1.0", "0.1.1"]);

    Fixture { tmp, ws, ww }
}

/// The seam, stated as one test: the verb runs exactly where the verb it was
/// split out of is refused.
#[test]
fn materialize_runs_in_a_workweave_where_activate_is_refused() {
    if common::skip_without_tool("cargo") {
        return;
    }
    let f = fixture();

    let (activate_ok, activate_report) = f.rwv(&["activate", "app"], &f.ww);
    assert!(
        !activate_ok,
        "precondition: `rwv activate` is refused in a workweave:\n{activate_report}"
    );

    let lock = f.ww.join("projects/app/Cargo.lock");
    assert!(
        !lock.exists(),
        "precondition: the workweave starts without a lock"
    );

    let (ok, report) = f.rwv(&["materialize"], &f.ww);
    assert!(
        ok,
        "`rwv materialize` should succeed in a workweave:\n{report}"
    );
    assert!(
        lock.is_file(),
        "`rwv materialize` should have run the hook that produces {}:\n{report}",
        lock.display()
    );
}

/// Selection is the operation this verb does not perform. A workweave root has
/// no `.rwv-active` at all and must not acquire one; the primary's must not
/// change while a workweave materializes.
///
/// Every assertion here is over a selection pointer, which is rwv's own file;
/// the ecosystem tool is reached only because materializing runs the install
/// hooks on the way. So both runs get a stand-in `cargo` and no other tool,
/// and what the pointers hold is the same on a machine with no toolchain as on
/// one with every toolchain. The sibling tests in this file that read the
/// resolve out of the generated lock cannot do this and keep the real tool.
///
/// Unix only, since the stand-in is a script resolved off `PATH` —
/// `common::cargo_stand_in_path` states why that does not port.
#[cfg(unix)]
#[test]
fn materialize_leaves_selection_state_untouched() {
    let f = fixture();
    let path = common::cargo_stand_in_path(&f.beside_the_weave("stand-in-bin"));
    let path = Some(path.as_os_str());
    let primary_pointer = f.ws.join(".rwv-active");
    let before = std::fs::read(&primary_pointer).unwrap();

    let (ok, report) = f.rwv_with_path(&["materialize"], &f.ww, path);
    assert!(ok, "materialize should succeed:\n{report}");
    assert!(
        !f.ww.join(".rwv-active").exists(),
        "a workweave root must not acquire a selection pointer"
    );
    assert_eq!(
        std::fs::read(&primary_pointer).unwrap(),
        before,
        "materializing a workweave must not touch primary's selection"
    );

    let (ok, report) = f.rwv_with_path(&["materialize"], &f.ws, path);
    assert!(ok, "materialize should succeed at primary:\n{report}");
    assert_eq!(
        std::fs::read(&primary_pointer).unwrap(),
        before,
        "materializing at primary must not rewrite the selection pointer"
    );
}

/// With no project presented there is nothing to materialize, and the refusal
/// names the verb that gives the checkout one.
#[test]
fn materialize_without_an_active_project_names_activate() {
    let f = fixture();
    std::fs::remove_file(f.ws.join(".rwv-active")).unwrap();

    let (ok, report) = f.rwv(&["materialize"], &f.ws);
    assert!(
        !ok,
        "materialize must refuse when no project is presented:\n{report}"
    );
    assert!(
        report.contains("rwv activate"),
        "the refusal must name the verb that selects a project:\n{report}"
    );
}

/// The verb takes no project name. Accepting one would make it a selection
/// verb wearing a materialize label — the exact conflation it was split out
/// of.
#[test]
fn materialize_takes_no_project_argument() {
    let f = fixture();
    let (ok, report) = f.rwv(&["materialize", "app"], &f.ws);
    assert!(!ok, "materialize must reject a project argument:\n{report}");
}

/// The resolve somebody pinned back is what cargo goes on from; only a lock
/// made from nothing takes the newest.
#[test]
fn materialize_goes_on_from_a_lock_pinned_back_and_regenerate_starts_from_nothing() {
    if common::skip_without_tool("cargo") {
        return;
    }
    let f = fixture();
    let (ok, report) = f.rwv(&["materialize"], &f.ww);
    assert!(ok, "{report}");
    let lock = common::under(&f.ww, "projects/app/Cargo.lock");
    let version = || locked_pinnable_version(&std::fs::read_to_string(&lock).unwrap());
    let generated = std::fs::read_to_string(&lock).unwrap();
    assert_eq!(version().as_deref(), Some("0.1.1"));
    let pinned = generated.replace(r#"version = "0.1.1""#, r#"version = "0.1.0""#);
    std::fs::write(&lock, &pinned).unwrap();

    for (command, then) in [
        (&["materialize"][..], "0.1.0"),
        (&["materialize", "--regenerate"], "0.1.1"),
    ] {
        let (ok, report) = f.rwv(command, &f.ww);
        assert!(ok, "{report}");
        assert_eq!(version().as_deref(), Some(then), "{command:?}: {report}");
    }
}
