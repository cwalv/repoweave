//! A project with no member repos stays CLEAN.
//!
//! vscode-workspace authors a `.code-workspace` for every project, members or
//! none, and what it writes is a function of the project's name and settings
//! alone: emptying the membership changes nothing in it, so no `doctor` pass
//! reports drift, and a `--fix` writes nothing.
//!
//! The `.code-workspace` is deliberately not gitignore-eligible and not
//! whole-deletable: rwv owns the `rwv.generated` object, the operator owns
//! `folders` and everything else. So convergence here must not be reached by
//! deleting the file.

use std::path::{Path, PathBuf};

use crate::common;

fn git_init_with_commit(dir: &Path) {
    common::git_in(dir, &["init", "--initial-branch=main"]);
    common::git_in(dir, &["config", "user.email", "test@test.com"]);
    common::git_in(dir, &["config", "user.name", "Test"]);
    common::git_in(dir, &["add", "-A"]);
    common::git_in(dir, &["commit", "-m", "init"]);
}

struct Weave {
    _tmp: tempfile::TempDir,
    ws: PathBuf,
}

impl Weave {
    fn code_workspace(&self) -> PathBuf {
        self.ws.join("projects/app/app.code-workspace")
    }

    fn manifest(&self) -> PathBuf {
        self.ws.join("projects/app/rwv.toml")
    }

    /// Run `rwv` and return (success, combined output).
    fn rwv(&self, args: &[&str]) -> (bool, String) {
        let out = common::rwv()
            .args(args)
            .current_dir(&self.ws)
            .output()
            .expect("rwv should run");
        (
            out.status.success(),
            format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        )
    }

    /// The vscode-workspace lines of a `rwv doctor` pass.
    fn vscode_findings(&self) -> Vec<String> {
        let (_, report) = self.rwv(&["doctor"]);
        report
            .lines()
            .filter(|l| l.contains("vscode-workspace"))
            .map(str::to_string)
            .collect()
    }
}

/// A weave whose project starts with one member repo and has it authored.
fn weave_with_one_member() -> Weave {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("projects/app")).unwrap();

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
        ws.join("projects/app/rwv.toml"),
        "history = \"linear\"\n[repositories.\"github/acme/lib\"]\ntype = \"git\"\nurl = \"https://github.com/acme/lib.git\"\nbranch = \"main\"\nrole = \"owned\"\n",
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

    Weave { _tmp: tmp, ws }
}

/// Emptying a project's membership leaves its `.code-workspace` as it was:
/// nothing is reported, and `--fix` rewrites nothing.
#[test]
fn an_emptied_membership_leaves_the_workspace_file_as_it_was() {
    let w = weave_with_one_member();
    let before = std::fs::read_to_string(w.code_workspace()).unwrap();
    std::fs::write(w.manifest(), "history = \"linear\"\n[repositories]\n").unwrap();

    assert!(w.vscode_findings().is_empty(), "{:#?}", w.vscode_findings());
    let (fixed, report) = w.rwv(&["doctor", "--fix"]);
    assert!(fixed, "`doctor --fix` should succeed:\n{report}");
    assert_eq!(
        std::fs::read_to_string(w.code_workspace()).unwrap(),
        before,
        "{report}"
    );
    assert!(w.vscode_findings().is_empty(), "{report}");
}

/// Convergence must not be reached by discarding what the operator wrote. The
/// `.code-workspace` is a hybrid, always-committed file: rwv owns the
/// `rwv.generated` object and nothing else in it.
#[test]
fn converging_a_zero_repo_project_keeps_operator_content() {
    let w = weave_with_one_member();

    let authored = std::fs::read_to_string(w.code_workspace()).unwrap();
    std::fs::write(
        w.code_workspace(),
        authored.replace(
            "\"settings\": {",
            "\"extensions\": { \"recommendations\": [\"rust-lang.rust-analyzer\"] },\n  \
             \"settings\": {\n    \"editor.tabSize\": 7,",
        ),
    )
    .unwrap();
    std::fs::write(w.manifest(), "history = \"linear\"\n[repositories]\n").unwrap();

    let (fixed, report) = w.rwv(&["doctor", "--fix"]);
    assert!(fixed, "`doctor --fix` should succeed:\n{report}");

    let converged = std::fs::read_to_string(w.code_workspace()).unwrap();
    assert!(
        w.code_workspace().is_file(),
        "convergence must not delete a file the operator co-owns"
    );
    assert!(
        converged.contains("rust-lang.rust-analyzer"),
        "the operator's extension recommendations must survive:\n{converged}"
    );
    assert!(
        converged.contains("\"editor.tabSize\": 7"),
        "the operator's settings must survive:\n{converged}"
    );
    assert!(
        w.vscode_findings().is_empty(),
        "and the project must still reach CLEAN"
    );
}
