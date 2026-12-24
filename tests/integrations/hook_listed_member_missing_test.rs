//! An install hook does not run its tool over a member list that names a member
//! whose checkout or manifest is gone: `rwv materialize` fails, names the
//! member and the way on, and leaves every file as it was.
//!
//! The tool is a stand-in that logs each run, so "the tool did not run" is
//! measured and no host tool decides the outcome.
//!
//! Unix only: the stand-in is a shebang script a child resolves off `PATH`.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::common;

struct Eco {
    integration: &'static str,
    tool: &'static str,
    manifest: &'static str,
    text: &'static str,
    rival: Option<&'static str>,
}

const NPM: Eco = Eco {
    integration: "npm-workspaces",
    tool: "npm",
    manifest: "package.json",
    text: "{\"name\": \"m\", \"version\": \"1.0.0\"}\n",
    rival: None,
};
const PNPM: Eco = Eco {
    integration: "pnpm-workspaces",
    tool: "pnpm",
    manifest: "package.json",
    text: "{\"name\": \"m\", \"version\": \"1.0.0\"}\n",
    rival: Some("npm-workspaces"),
};
const UV: Eco = Eco {
    integration: "uv-workspace",
    tool: "uv",
    manifest: "pyproject.toml",
    text: "[project]\nname = \"m\"\nversion = \"0.1.0\"\n",
    rival: None,
};

fn remote(tmp: &Path, eco: &Eco, name: &str) -> String {
    let work = tmp.join("src").join(name);
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join(eco.manifest), eco.text).unwrap();
    common::git_in(&work, &["init", "--initial-branch=main"]);
    common::git_in(&work, &["config", "user.email", "test@test.com"]);
    common::git_in(&work, &["config", "user.name", "Test"]);
    common::git_in(&work, &["add", "-A"]);
    common::git_in(&work, &["commit", "-m", "init"]);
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
    eco: &'static Eco,
}

impl Weave {
    fn new(eco: &'static Eco) -> Self {
        let tmp = common::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        let project = ws.join("projects/app");
        std::fs::create_dir_all(&project).unwrap();
        let mut toml = String::new();
        for name in ["one", "two"] {
            let url = remote(tmp.path(), eco, name);
            common::git_in(
                tmp.path(),
                &[
                    "clone",
                    &url,
                    &ws.join("github/acme").join(name).to_string_lossy(),
                ],
            );
            toml.push_str(&format!(
                "[repositories.\"github/acme/{name}\"]\ntype = \"git\"\nurl = \"{url}\"\n\
                 branch = \"main\"\nrole = \"owned\"\n\n"
            ));
        }
        toml.push_str("[integrations.vscode-workspace]\nenabled = false\n");
        toml.push_str(&format!(
            "[integrations.{}]\nenabled = true\n",
            eco.integration
        ));
        if let Some(rival) = eco.rival {
            toml.push_str(&format!("[integrations.{rival}]\nenabled = false\n"));
        }
        std::fs::write(project.join("rwv.toml"), toml).unwrap();
        common::git_in(&project, &["init", "--initial-branch=main"]);
        common::git_in(&project, &["config", "user.email", "test@test.com"]);
        common::git_in(&project, &["config", "user.name", "Test"]);
        common::git_in(&project, &["add", "-A"]);
        common::git_in(&project, &["commit", "-m", "init"]);
        common::set_up_lock_driver_committed(&project);
        common::record_trunk(&project);
        std::fs::write(ws.join(".rwv-active"), "app\n").unwrap();

        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink(which::which("git").unwrap(), bin.join("git")).unwrap();
        let witness = tmp.path().join("tool-ran");
        common::write_executable(
            &bin.join(eco.tool),
            format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 10.20.0; exit 0; fi\n\
                 echo \"$PWD\" >> {}\nexit 0\n",
                witness.display()
            ),
        );
        let weave = Weave {
            tmp,
            ws,
            bin,
            witness,
            eco,
        };
        let fixed = weave.rwv(&["doctor", "--fix"]);
        assert!(fixed.0, "fixture: doctor --fix failed:\n{}", fixed.1);
        common::pin_every_member(&weave.ws);
        common::git_in(&project, &["add", "-A"]);
        common::git_in(
            &project,
            &["commit", "-q", "--allow-empty", "-m", "fixture"],
        );
        weave
    }

    fn rwv(&self, args: &[&str]) -> (bool, String) {
        let _ = std::fs::remove_file(&self.witness);
        let out = common::rwv()
            .args(args)
            .current_dir(&self.ws)
            .env("PATH", &self.bin)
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

    fn tool_ran(&self) -> bool {
        std::fs::read_to_string(&self.witness).is_ok_and(|w| !w.is_empty())
    }

    fn project_files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let project = self.ws.join("projects/app");
        let mut files = BTreeMap::new();
        let mut pending = vec![project.clone()];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.file_name().is_some_and(|n| n == ".git") {
                    continue;
                }
                if path.is_dir() {
                    pending.push(path);
                } else {
                    files.insert(
                        path.strip_prefix(&project).unwrap().to_path_buf(),
                        std::fs::read(&path).unwrap_or_default(),
                    );
                }
            }
        }
        files
    }

    fn refuses_with(&self, parts: &[&str]) {
        let before = self.project_files();
        let (ok, text) = self.rwv(&["materialize"]);
        assert!(!ok, "materialize should fail:\n{text}");
        for part in parts {
            assert!(text.contains(part), "missing `{part}`:\n{text}");
        }
        assert!(!self.tool_ran(), "the tool ran:\n{text}");
        assert!(
            self.project_files() == before,
            "a file in the project changed:\n{text}"
        );
    }
}

fn a_missing_checkout_refuses_and_names_the_way_back(eco: &'static Eco) {
    let weave = Weave::new(eco);
    let (ok, text) = weave.rwv(&["materialize"]);
    assert!(ok && weave.tool_ran(), "control: the tool runs:\n{text}");

    std::fs::remove_dir_all(weave.ws.join("github/acme/two")).unwrap();
    weave.refuses_with(&[
        eco.integration,
        "`github/acme/two`",
        "its checkout is missing",
        "`rwv update`",
        "the lock stays as it was",
    ]);
}

fn a_missing_manifest_refuses_and_names_the_way_on(eco: &'static Eco) {
    let weave = Weave::new(eco);
    std::fs::remove_file(weave.ws.join("github/acme/two").join(eco.manifest)).unwrap();
    weave.refuses_with(&[
        eco.integration,
        "`github/acme/two`",
        &format!("{} is missing", eco.manifest),
        "`rwv member remove github/acme/two`",
    ]);

    let (ok, text) = weave.rwv(&["integration", "set", eco.integration, "install", "false"]);
    assert!(ok, "install = false failed:\n{text}");
    let (ok, text) = weave.rwv(&["materialize"]);
    assert!(
        ok && !weave.tool_ran(),
        "install = false: no refusal, no run:\n{text}"
    );
}

#[test]
fn npm_a_missing_checkout_refuses() {
    a_missing_checkout_refuses_and_names_the_way_back(&NPM);
}

#[test]
fn npm_a_missing_manifest_refuses() {
    a_missing_manifest_refuses_and_names_the_way_on(&NPM);
}

#[test]
fn pnpm_a_missing_checkout_refuses() {
    a_missing_checkout_refuses_and_names_the_way_back(&PNPM);
}

#[test]
fn pnpm_a_missing_manifest_refuses() {
    a_missing_manifest_refuses_and_names_the_way_on(&PNPM);
}

#[test]
fn uv_a_missing_checkout_refuses() {
    a_missing_checkout_refuses_and_names_the_way_back(&UV);
}

#[test]
fn uv_a_missing_manifest_refuses() {
    a_missing_manifest_refuses_and_names_the_way_on(&UV);
}
