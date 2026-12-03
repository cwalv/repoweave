//! The `[patch.*]` entries cargo-workspace writes follow `patch` and
//! `patch-surface` both ways, and `rwv doctor --fix` is enough to get there
//! from a hand edit of either: what the settings ask for and is missing is
//! drift it writes, and what rwv marked and the settings no longer ask for is
//! drift it strips, on whichever surface it was left.
//!
//! Unix only: the `cargo` stand-in is a shebang script a child resolves off
//! `PATH`, the boundary `common::cargo_stand_in_path` states.
#![cfg(unix)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::common;

struct Weave {
    _tmp: tempfile::TempDir,
    ws: PathBuf,
    path: OsString,
}

/// `alpha` consumes `beta` from the registry, so `derived` patches `beta`.
fn weave(cargo_settings: &str) -> Weave {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let project = ws.join("projects/app");
    std::fs::create_dir_all(&project).unwrap();
    let mut manifest = String::from("history = \"linear\"\n\n");
    for (name, deps) in [
        ("alpha", "\n[dependencies]\nbeta = \"0.1\"\n"),
        ("beta", ""),
    ] {
        let member = ws.join("github/acme").join(name);
        std::fs::create_dir_all(member.join("src")).unwrap();
        std::fs::write(
            member.join("Cargo.toml"),
            format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{deps}"
            ),
        )
        .unwrap();
        std::fs::write(member.join("src/lib.rs"), "").unwrap();
        commit_all(&member);
        manifest.push_str(&format!(
            "[repositories.\"github/acme/{name}\"]\ntype = \"git\"\n\
             url = \"https://github.com/acme/{name}.git\"\nbranch = \"main\"\nrole = \"owned\"\n\n"
        ));
    }
    manifest.push_str("[integrations.cargo-workspace]\nenabled = true\n");
    manifest.push_str(cargo_settings);
    std::fs::write(project.join("rwv.toml"), manifest).unwrap();
    commit_all(&project);
    common::record_trunk(&project);
    std::fs::write(ws.join(".rwv-active"), "app\n").unwrap();
    let path = common::cargo_stand_in_path(&tmp.path().join("bin"));
    Weave {
        _tmp: tmp,
        ws,
        path,
    }
}

fn commit_all(dir: &Path) {
    common::git_in(dir, &["init", "--initial-branch=main"]);
    common::git_in(dir, &["config", "user.email", "test@test.com"]);
    common::git_in(dir, &["config", "user.name", "Test"]);
    common::git_in(dir, &["add", "-A"]);
    common::git_in(dir, &["commit", "-m", "init"]);
}

impl Weave {
    fn rwv(&self, args: &[&str]) -> String {
        let out = common::rwv()
            .args(args)
            .current_dir(&self.ws)
            .env("PATH", &self.path)
            .output()
            .unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.status.success(),
            "`rwv {}` failed:\n{said}",
            args.join(" ")
        );
        said
    }

    fn settings(&self, cargo_settings: &str) {
        let path = self.ws.join("projects/app/rwv.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        let (head, _) = text
            .split_once("[integrations.cargo-workspace]\nenabled = true\n")
            .unwrap();
        std::fs::write(
            &path,
            format!("{head}[integrations.cargo-workspace]\nenabled = true\n{cargo_settings}"),
        )
        .unwrap();
    }

    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.ws.join("projects/app").join(file)).unwrap_or_default()
    }

    /// The `managed-file-drift` findings doctor raises, as `file: message`.
    fn drift(&self) -> Vec<String> {
        let out = common::rwv()
            .args(["doctor", "--json"])
            .current_dir(&self.ws)
            .env("PATH", &self.path)
            .output()
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        json["issues"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["integration"] == "cargo-workspace" && i["kind"] == "managed-file-drift")
            .map(|i| i["message"].as_str().unwrap().to_owned())
            .collect()
    }
}

const CONFIG: &str = ".cargo/config.toml";

fn patched(text: &str) -> bool {
    text.contains("# managed by rwv\nbeta = { path =")
}

#[test]
fn a_hand_set_patch_is_drift_doctor_fix_writes() {
    let w = weave("");
    w.rwv(&["doctor", "--fix"]);
    assert!(!patched(&w.read("Cargo.toml")), "{}", w.read("Cargo.toml"));

    w.settings("patch = \"derived\"\n");
    let drift = w.drift();
    assert!(
        drift
            .iter()
            .any(|m| m.contains("Cargo.toml") && m.contains("[patch.*]")),
        "{drift:?}"
    );
    w.rwv(&["doctor", "--fix"]);
    assert!(patched(&w.read("Cargo.toml")), "{}", w.read("Cargo.toml"));
    assert_eq!(w.drift(), Vec::<String>::new());
}

#[test]
fn patch_off_strips_the_entries_rwv_marked_on_either_surface() {
    for surface in ["manifest", "cargo-config"] {
        let file = if surface == "manifest" {
            "Cargo.toml"
        } else {
            CONFIG
        };
        let w = weave(&format!(
            "patch = \"derived\"\npatch-surface = \"{surface}\"\n"
        ));
        w.rwv(&["doctor", "--fix"]);
        assert!(patched(&w.read(file)), "{surface}: {}", w.read(file));

        w.settings(&format!("patch = \"off\"\npatch-surface = \"{surface}\"\n"));
        assert!(
            !w.drift().is_empty(),
            "{surface}: rwv's leftover entries are drift"
        );
        w.rwv(&["doctor", "--fix"]);
        assert!(
            !w.read(file).contains("[patch"),
            "{surface}: {}",
            w.read(file)
        );
        assert_eq!(w.drift(), Vec::<String>::new(), "{surface}");
    }
}

#[test]
fn a_surface_switch_moves_the_entries_and_strips_the_surface_left() {
    let w = weave("patch = \"derived\"\npatch-surface = \"cargo-config\"\n");
    w.rwv(&["doctor", "--fix"]);
    assert!(patched(&w.read(CONFIG)), "{}", w.read(CONFIG));

    w.settings("patch = \"derived\"\npatch-surface = \"manifest\"\n");
    let drift = w.drift();
    assert!(
        drift.iter().any(|m| m.contains("config.toml")),
        "the entries left on the config surface are drift: {drift:?}"
    );
    w.rwv(&["doctor", "--fix"]);
    assert!(patched(&w.read("Cargo.toml")), "{}", w.read("Cargo.toml"));
    assert!(!w.read(CONFIG).contains("[patch"), "{}", w.read(CONFIG));
    assert_eq!(w.drift(), Vec::<String>::new());
}
