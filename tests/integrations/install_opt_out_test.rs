//! An integration whose install hook cannot succeed on this host does not make
//! a membership change fail, and `install = false` stops the hook for every
//! verb, `rwv materialize` included.
//!
//! The `uv` stand-in prints what a failed C-extension build prints and exits 1
//! while a flag file exists, so no host toolchain decides the outcome, and it
//! logs each run so "the hook did not run" is measured.
//!
//! Unix only: the stand-in is a shebang script a child resolves off `PATH`.

#![cfg(unix)]

use std::path::{Path, PathBuf};

use crate::common;

const PYPROJECT: &str = "[project]\nname = \"m\"\nversion = \"0.1.0\"\n";
const DISABLE: &str = "rwv integration set uv-workspace install false";
const ENABLE: &str = "rwv integration set uv-workspace install true";

fn git_init_with_commit(dir: &Path) {
    common::git_in(dir, &["init", "--initial-branch=main"]);
    common::git_in(dir, &["config", "user.email", "test@test.com"]);
    common::git_in(dir, &["config", "user.name", "Test"]);
    common::git_in(dir, &["add", "-A"]);
    common::git_in(dir, &["commit", "-m", "init"]);
}

fn remote(tmp: &Path, name: &str) -> String {
    let work = tmp.join("src").join(name);
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("pyproject.toml"), PYPROJECT).unwrap();
    git_init_with_commit(&work);
    let bare = tmp.join(format!("{name}.git"));
    common::git_in(
        tmp,
        &[
            "clone",
            "--bare",
            &work.to_string_lossy(),
            &bare.to_string_lossy(),
        ],
    );
    common::file_url(&bare)
}

struct Weave {
    tmp: tempfile::TempDir,
    ws: PathBuf,
    bin: PathBuf,
    witness: PathBuf,
    failing: PathBuf,
}

struct Run {
    ok: bool,
    text: String,
}

impl Weave {
    fn new() -> Self {
        let tmp = common::tempdir().unwrap();
        let url = remote(tmp.path(), "py");
        let ws = tmp.path().join("ws");
        let project = ws.join("projects/app");
        std::fs::create_dir_all(&project).unwrap();
        common::git_in(
            tmp.path(),
            &["clone", &url, &ws.join("github/acme/py").to_string_lossy()],
        );
        std::fs::write(
            project.join("rwv.toml"),
            format!(
                "[repositories.\"github/acme/py\"]\ntype = \"git\"\nurl = \"{url}\"\n\
                 branch = \"main\"\nrole = \"owned\"\n\n\
                 [integrations.vscode-workspace]\nenabled = false\n"
            ),
        )
        .unwrap();
        git_init_with_commit(&project);
        common::set_up_lock_driver_committed(&project);
        common::record_trunk(&project);
        std::fs::write(ws.join(".rwv-active"), "app\n").unwrap();

        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink(which::which("git").unwrap(), bin.join("git")).unwrap();
        let witness = tmp.path().join("uv-ran");
        let failing = tmp.path().join("uv-fails");
        common::write_executable(
            &bin.join("uv"),
            format!(
                "#!/bin/sh\necho \"$PWD\" >> {}\n\
                 if [ -e {} ]; then\n\
                 echo 'fatal error: Python.h: No such file or directory' >&2\n\
                 exit 1\nfi\nexit 0\n",
                witness.display(),
                failing.display()
            ),
        );
        let weave = Weave {
            tmp,
            ws,
            bin,
            witness,
            failing,
        };
        weave.ok(&["doctor", "--fix"]);
        common::pin_every_member(&weave.ws);
        common::git_in(&project, &["add", "-A"]);
        common::git_in(
            &project,
            &["commit", "-q", "--allow-empty", "-m", "fixture"],
        );
        weave
    }

    fn envs(&self) -> Vec<(String, String)> {
        vec![("PATH".to_string(), self.bin.display().to_string())]
    }

    fn rwv(&self, args: &[&str]) -> Run {
        let _ = std::fs::remove_file(&self.witness);
        let out = common::rwv()
            .args(args)
            .current_dir(&self.ws)
            .env("PATH", &self.bin)
            .output()
            .expect("rwv should run");
        Run {
            ok: out.status.success(),
            text: format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        }
    }

    fn ok(&self, args: &[&str]) -> Run {
        let run = self.rwv(args);
        assert!(run.ok, "`rwv {}` failed:\n{}", args.join(" "), run.text);
        run
    }

    fn run_as_printed(&self, said: &Run, command: &str) -> Run {
        let _ = std::fs::remove_file(&self.witness);
        let advised = common::advised_command(&said.text, command);
        assert_eq!(advised, command);
        let out = common::run_advised_with_env(&advised, &self.ws, &self.envs());
        let run = Run {
            ok: out.status.success(),
            text: format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        };
        assert!(run.ok, "`{command}` failed:\n{}", run.text);
        run
    }

    fn uv_ran(&self) -> bool {
        std::fs::read_to_string(&self.witness).is_ok_and(|w| !w.is_empty())
    }

    fn fail_uv(&self) {
        std::fs::write(&self.failing, "").unwrap();
    }

    fn mend_uv(&self) {
        std::fs::remove_file(&self.failing).unwrap();
    }

    fn committed(&self, file: &str) -> String {
        common::git_in(
            self.ws.join("projects/app"),
            &["show", &format!("HEAD:{file}")],
        )
    }

    fn new_member(&self) -> String {
        remote(self.tmp.path(), "py2")
    }
}

#[test]
fn a_failed_install_hook_does_not_fail_a_membership_change_and_install_false_stops_it() {
    let weave = Weave::new();
    weave.fail_uv();

    let url = weave.new_member();
    let added = weave.ok(&["member", "add", &url]);
    assert!(weave.uv_ran(), "fixture: the hook ran and failed");
    for part in [
        "Python.h",
        "uv-workspace: the install hook failed",
        "`rwv materialize`",
        &format!("`{DISABLE}`"),
    ] {
        assert!(
            added.text.contains(part),
            "missing `{part}`:\n{}",
            added.text
        );
    }
    assert!(
        weave.committed("rwv.toml").contains("github/")
            && weave.committed("rwv.toml").contains("py2"),
        "the member is in the committed manifest:\n{}",
        weave.committed("rwv.toml")
    );
    assert!(
        weave.committed("rwv.lock").contains("py2"),
        "the member is in the committed lock:\n{}",
        weave.committed("rwv.lock")
    );

    weave.run_as_printed(&added, DISABLE);
    assert!(
        weave.committed("rwv.toml").contains("install = false"),
        "the setting is committed:\n{}",
        weave.committed("rwv.toml")
    );

    let skipped = weave.ok(&["materialize"]);
    assert!(
        !weave.uv_ran(),
        "install = false: no hook runs:\n{}",
        skipped.text
    );
    for part in [
        "uv-workspace: the install hook did not run",
        &format!("`{ENABLE}`"),
    ] {
        assert!(
            skipped.text.contains(part),
            "missing `{part}`:\n{}",
            skipped.text
        );
    }

    weave.mend_uv();
    weave.run_as_printed(&skipped, ENABLE);
    let ran = weave.ok(&["materialize"]);
    assert!(
        weave.uv_ran(),
        "install = true: the hook runs again:\n{}",
        ran.text
    );
    assert!(
        !ran.text.contains("[skipped]"),
        "control: nothing is skipped:\n{}",
        ran.text
    );
}

#[test]
fn materialize_still_fails_on_a_failed_hook() {
    let weave = Weave::new();
    weave.fail_uv();

    let run = weave.rwv(&["materialize"]);
    assert!(
        weave.uv_ran() && !run.ok,
        "running hooks is this verb's job, so a failed one fails it:\n{}",
        run.text
    );
    assert!(run.text.contains("Python.h"), "{}", run.text);
}

#[test]
fn a_hand_edited_install_false_is_honored_by_the_next_verb() {
    let weave = Weave::new();
    let manifest = weave.ws.join("projects/app/rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(
        &manifest,
        format!("{text}\n[integrations.uv-workspace]\ninstall = false\n"),
    )
    .unwrap();

    let run = weave.ok(&["materialize"]);
    assert!(!weave.uv_ran(), "the edit stops the hook:\n{}", run.text);
    assert!(
        run.text
            .contains("uv-workspace: the install hook did not run"),
        "{}",
        run.text
    );
}

#[test]
fn install_takes_a_boolean() {
    let weave = Weave::new();
    let run = weave.rwv(&["integration", "set", "uv-workspace", "install", "\"no\""]);
    assert!(!run.ok, "{}", run.text);
    assert!(run.text.contains("install"), "{}", run.text);
}

#[test]
fn unsetting_install_restores_the_hook() {
    let weave = Weave::new();
    weave.ok(&["integration", "set", "uv-workspace", "install", "false"]);
    weave.ok(&["integration", "set", "uv-workspace", "install", "--unset"]);
    let manifest = std::fs::read_to_string(weave.ws.join("projects/app/rwv.toml")).unwrap();
    assert!(!manifest.contains("install"), "{manifest}");

    let run = weave.ok(&["materialize"]);
    assert!(weave.uv_ran(), "the default runs the hook:\n{}", run.text);
}

fn files_outside_git(dir: &Path, except: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            if path.file_name().is_some_and(|name| name == ".git") || path == except {
                continue;
            }
            if kind.is_dir() {
                stack.push(path);
            } else {
                files.push((path.clone(), std::fs::read(&path).unwrap_or_default()));
            }
        }
    }
    files.sort();
    files
}

/// Rewriting an earlier release's flat digests ledger runs no install hook and
/// writes nothing but the ledger.
#[test]
fn a_digests_ledger_migration_runs_no_install_hook() {
    let weave = Weave::new();
    weave.ok(&["materialize"]);
    assert!(weave.uv_ran(), "fixture: materialize runs the hook");

    let ledger = weave.ws.join("projects/app/.rwv-owned-digests");
    std::fs::write(&ledger, "{\n  \"uv.lock\": \"sha256:0123\"\n}").unwrap();
    let before = files_outside_git(&weave.ws, &ledger);

    let migrated = weave.ok(&["doctor", "--migrate"]);
    assert!(
        migrated.text.contains("[migrated] digests-format"),
        "{}",
        migrated.text
    );
    assert!(!weave.uv_ran(), "no hook ran:\n{}", migrated.text);
    assert_eq!(files_outside_git(&weave.ws, &ledger), before);
}
