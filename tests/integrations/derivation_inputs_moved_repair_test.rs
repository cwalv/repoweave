//! A generation whose inputs move while the generator runs.
//!
//! Unix only: the runs get a stand-in `cargo`, a script resolved off `PATH`,
//! for the reason `common::cargo_stand_in_path` states.
#![cfg(unix)]

use std::path::PathBuf;

use crate::common;
use repoweave::refusal::RefusalKind;

struct Weave {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    ws: PathBuf,
    bin: PathBuf,
    path: std::ffi::OsString,
}

impl Weave {
    fn new() -> Weave {
        let tmp = common::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let ws = root.join("ws");
        std::fs::create_dir_all(ws.join("projects")).unwrap();
        let bin = root.join("stand-in-bin");
        let path = common::cargo_stand_in_path(&bin);
        let weave = Weave {
            _tmp: tmp,
            root,
            ws,
            bin,
            path,
        };
        let init = weave.rwv(&["init", "demo", "--history", "linear"]);
        assert!(init.status.success());
        weave
    }

    fn rwv(&self, args: &[&str]) -> std::process::Output {
        common::rwv()
            .args(args)
            .current_dir(&self.ws)
            .env("PATH", &self.path)
            .output()
            .unwrap()
    }

    fn origin(&self, name: &str, files: &[(&str, &str)]) -> String {
        let bare = self.root.join(format!("origin/acme/{name}.git"));
        std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
        common::git_in(
            bare.parent().unwrap(),
            &[
                "init",
                "--bare",
                "--initial-branch=main",
                bare.to_str().unwrap(),
            ],
        );
        let seed = self.root.join(format!("seed-{name}"));
        common::git_in(
            &self.root,
            &["clone", bare.to_str().unwrap(), seed.to_str().unwrap()],
        );
        common::git_in(&seed, &["config", "user.email", "test@test.com"]);
        common::git_in(&seed, &["config", "user.name", "Test"]);
        std::fs::write(seed.join("README"), "seed").unwrap();
        for (path, content) in files {
            let file = common::under(&seed, path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, content).unwrap();
        }
        common::git_in(&seed, &["add", "."]);
        common::git_in(&seed, &["commit", "-m", "initial"]);
        common::git_in(&seed, &["push", "origin", "main"]);
        common::file_url(&bare)
    }
}

impl Weave {
    /// A weave with one cargo member whose generation rwv has accepted, then
    /// a `cargo` that, the first time it generates, rewrites `Cargo.lock` and
    /// edits `rwv.toml`, an input the generation attests, mid-run.
    fn with_a_cargo_that_edits_an_input_once(&self) {
        let server = self.origin(
            "server",
            &[
                (
                    "Cargo.toml",
                    "[package]\nname = \"server\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
                ),
                ("src/lib.rs", ""),
            ],
        );
        let added = self.rwv(&["member", "add", &server]);
        assert!(added.status.success(), "{}", common::cli::describe(&added));
        let once = self.root.join("edited-once");
        common::write_executable(
            &self.bin.join("cargo"),
            format!(
                "#!/bin/sh\ncase \"$1\" in\n  generate-lockfile|fetch|update)\n    [ -s Cargo.lock ] || printf 'version = 4\\n' > Cargo.lock\n    [ -e {once} ] || {{ : > {once}; echo '# resolved again' >> Cargo.lock; echo '# edited mid-generation' >> projects/demo/rwv.toml; }} ;;\nesac\nexit 0\n",
                once = once.display()
            ),
        );
    }

    fn doctor_reports_nothing(&self) -> bool {
        let out = common::rwv()
            .args(["doctor", "--all", "--json"])
            .current_dir(&self.ws)
            .env("PATH", &self.path)
            .output()
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        ["violations", "advisories", "issues"]
            .iter()
            .all(|key| json[key].as_array().unwrap().is_empty())
    }
}

/// An input the generation attests moved while `cargo` ran. The first message
/// promises two steps: re-run, and where what the generator left differs from
/// the last accepted generation, answer which of the two to keep. Taken as
/// printed, the re-run stops on `unaccepted-generated-content`, and the flag it
/// prints has to end in an accepted generation and a quiet doctor; a chain that
/// stayed refused, or recorded nothing, would leave the file stale for good.
#[test]
fn a_generation_whose_input_moved_is_recorded_by_the_rerun_and_the_printed_flag() {
    let weave = Weave::new();
    weave.with_a_cargo_that_edits_an_input_once();

    let first = weave.rwv(&["materialize"]);
    let text = common::cli::refused(&first, RefusalKind::DerivationInputsMoved);
    assert!(
        text.contains("input(s) it was derived from changed while it was being generated")
            && text.contains("projects/demo/rwv.toml"),
        "{text}"
    );
    assert!(!weave.doctor_reports_nothing(), "nothing was recorded");

    let rerun = weave.rwv(&["materialize"]);
    let text = common::cli::refused(&rerun, RefusalKind::UnacceptedGeneratedContent);
    let flag = common::advised_command(&text, "--regenerate-drifted");
    let settled = weave.rwv(&["materialize", &flag]);
    assert!(
        settled.status.success(),
        "{}",
        common::cli::describe(&settled)
    );

    assert!(weave.doctor_reports_nothing());
    let again = weave.rwv(&["materialize"]);
    assert!(again.status.success(), "{}", common::cli::describe(&again));
}
