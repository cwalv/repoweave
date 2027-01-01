//! A lock file a tool wrote at the weave root where its link should have
//! taken the write is the tool's output, and reaches the project directory.
//!
//! The link stands before the file so a tool's write lands in the project, and
//! the tools measured keep it. What leaves a real file at the root instead is a
//! renaming writer meeting a link that dangles (`pnpm`'s first lock) or any
//! writer meeting a link that is missing. The next verb used to find an
//! occupant there and refuse, every time, with the lock's changes stranded
//! where no repo tracks them. Now a verb that may write takes the file in and
//! puts the link back; one that may not names it and carries on.
//!
//! Unix only: the runs get stand-in tools, scripts resolved off `PATH`, for
//! the reason `common::cargo_stand_in_path` states.
#![cfg(unix)]

use std::path::PathBuf;

use crate::common;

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
        assert!(init.status.success(), "{}", stderr_of(&init));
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

    /// Add a member whose manifest makes cargo-workspace declare `Cargo.lock`;
    /// the stand-in `cargo` generates the lock, and the hook records it.
    fn add_cargo_member(&self) {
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
        let add = self.rwv(&["member", "add", &server]);
        assert!(add.status.success(), "fixture add: {}", stderr_of(&add));
        assert!(
            self.is_linked("Cargo.lock"),
            "fixture: the lock should be surfaced through its link"
        );
    }

    /// Commit the project's `name`, so history can give it back.
    fn commit_project_file(&self, name: &str) {
        let project = self.ws.join("projects/demo");
        common::git_in(&project, &["add", name]);
        common::commit_staged(&project, name);
    }

    /// Put a stand-in `name` on the runs' `PATH`, running `script`.
    fn stand_in(&self, name: &str, script: &str) {
        let tool = self.bin.join(name);
        common::write_executable(&tool, format!("#!/bin/sh\n{script}"));
    }

    /// Replace the lock's link with a real file holding `bytes`: a tool that
    /// ran while the link was missing.
    fn write_past_the_link(&self, bytes: &str) {
        let path = self.ws.join("Cargo.lock");
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, bytes).unwrap();
    }

    fn is_linked(&self, name: &str) -> bool {
        std::fs::read_link(self.ws.join(name)).ok()
            == Some(PathBuf::from(format!("projects/demo/{name}")))
    }

    fn is_real_file(&self, name: &str) -> bool {
        self.ws
            .join(name)
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
    }

    fn project_file(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.ws.join("projects/demo").join(name)).ok()
    }
}

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// `pnpm install` on a first generation: the link dangles, the tool renames
/// its new lock over it, and the verb that ran the tool takes the file in.
#[test]
fn a_lock_renamed_over_its_dangling_link_is_adopted_by_the_verb_that_ran_the_tool() {
    let weave = Weave::new();
    let mv = which::which("mv").expect("mv must be resolvable to run this test");
    weave.stand_in(
        "npm",
        &format!(
            "printf '{{\"lockfileVersion\": 3}}\\n' > package-lock.json.tmp\n\
             {} package-lock.json.tmp package-lock.json\n",
            mv.display()
        ),
    );
    let web = weave.origin(
        "web",
        &[(
            "package.json",
            "{\"name\": \"web\", \"version\": \"1.0.0\"}\n",
        )],
    );

    let add = weave.rwv(&["member", "add", &web]);

    assert!(add.status.success(), "{}", stderr_of(&add));
    assert_eq!(
        weave.project_file("package-lock.json").as_deref(),
        Some("{\"lockfileVersion\": 3}\n"),
        "the tool's lock must reach the project directory: {}",
        stderr_of(&add)
    );
    assert!(
        weave.is_linked("package-lock.json"),
        "and the link must stand again, so the next write goes through it"
    );
}

/// A tool that ran while the link was missing: the project copy is still the
/// lock rwv recorded. A setting leaves the tool's where it is and says so, and
/// `rwv materialize`, which it names, takes it in and relinks.
#[test]
fn a_lock_written_where_its_link_was_missing_is_named_by_a_setter_and_adopted_by_materialize() {
    let weave = Weave::new();
    weave.add_cargo_member();
    weave.write_past_the_link("version = 4\n# regenerated\n");
    let plain = weave.origin("plain", &[]);

    let add = weave.rwv(&["member", "add", &plain]);

    let said = stderr_of(&add);
    assert_eq!(add.status.code(), Some(3), "{said}");
    assert!(said.contains("Run `rwv materialize`"), "{said}");
    assert!(weave.is_real_file("Cargo.lock"), "{said}");
    let at_root = std::fs::read_to_string(weave.ws.join("Cargo.lock")).unwrap();
    assert_eq!(at_root, "version = 4\n# regenerated\n");

    let taken = weave.rwv(&["materialize"]);

    assert!(taken.status.success(), "{}", stderr_of(&taken));
    assert_eq!(
        weave.project_file("Cargo.lock").as_deref(),
        Some("version = 4\n# regenerated\n")
    );
    assert!(weave.is_linked("Cargo.lock"));
}

/// `rm package-lock.json && npm install newdep` over a committed lock. Nothing
/// records an npm lock's generation, but history holds the project's copy, so
/// `rwv materialize` takes the tool's in, and the change stands as the
/// project repo's diff against the commit.
#[test]
fn a_lock_written_where_its_link_was_missing_over_a_committed_copy_is_adopted() {
    let weave = Weave::new();
    weave.stand_in(
        "npm",
        "[ -e package-lock.json ] || printf '{\"lockfileVersion\": 3}\\n' > package-lock.json\n",
    );
    let web = weave.origin(
        "web",
        &[(
            "package.json",
            "{\"name\": \"web\", \"version\": \"1.0.0\"}\n",
        )],
    );
    let add = weave.rwv(&["member", "add", &web]);
    assert!(add.status.success(), "fixture add: {}", stderr_of(&add));
    assert_eq!(
        weave.project_file("package-lock.json").as_deref(),
        Some("{\"lockfileVersion\": 3}\n"),
        "fixture: the first lock is written through its link"
    );
    weave.commit_project_file("package-lock.json");
    let root_lock = weave.ws.join("package-lock.json");
    std::fs::remove_file(&root_lock).unwrap();
    std::fs::write(&root_lock, "{\"lockfileVersion\": 3, \"newdep\": 1}\n").unwrap();

    let taken = weave.rwv(&["materialize"]);

    assert!(taken.status.success(), "{}", stderr_of(&taken));
    assert!(
        weave.is_linked("package-lock.json"),
        "{}",
        stderr_of(&taken)
    );
    assert_eq!(
        weave.project_file("package-lock.json").as_deref(),
        Some("{\"lockfileVersion\": 3, \"newdep\": 1}\n")
    );
    let project = weave.ws.join("projects/demo");
    assert_eq!(
        common::git_in(&project, &["diff", "--name-only", "HEAD"]),
        "package-lock.json"
    );
    assert_eq!(
        common::git_in(&project, &["show", "HEAD:package-lock.json"]),
        "{\"lockfileVersion\": 3}",
        "and the copy it replaced is still in history"
    );
}

/// The project copy holds an edit no commit has: it is kept first, and the
/// tool's goes on.
#[test]
fn a_lock_changed_at_the_root_and_in_the_project_goes_on_from_the_root_and_the_other_is_kept() {
    let weave = Weave::new();
    weave.add_cargo_member();
    weave.commit_project_file("Cargo.lock");
    weave.write_past_the_link("# the tool's\n");
    std::fs::write(weave.ws.join("projects/demo/Cargo.lock"), "# edited\n").unwrap();

    let taken = weave.rwv(&["materialize"]);

    let stderr = stderr_of(&taken);
    assert!(taken.status.success(), "{stderr}");
    assert!(weave.is_linked("Cargo.lock"), "{stderr}");
    let taken = weave.project_file("Cargo.lock").unwrap();
    assert!(taken.starts_with("# the tool's\n"), "{taken}");
    let restores = stderr.matches("rwv restore-point restore ").count();
    assert_eq!(restores, 1, "{stderr}");
    let mut lines = stderr.lines().map(str::trim);
    let back = lines.find(|line| line.starts_with("rwv restore-point restore "));
    let back = run_advised_in(&weave, back.unwrap());
    assert!(back.status.success(), "{}", stderr_of(&back));
    let back = weave.project_file("Cargo.lock").unwrap();
    assert!(back.lines().eq(["# edited"]), "{back}");
}

/// Activate takes nothing into the project that it shows: it names the file and the
/// repair, and says by its status that something is left. The repair adopts it.
#[test]
fn activate_leaves_a_lock_written_past_its_link_and_doctor_fix_adopts_it() {
    let weave = Weave::new();
    weave.add_cargo_member();
    let recorded = weave.project_file("Cargo.lock").unwrap();
    weave.write_past_the_link("version = 4\n# regenerated\n");

    let activate = weave.rwv(&["activate", "demo"]);
    let stderr = stderr_of(&activate);

    assert_eq!(activate.status.code(), Some(3), "{stderr}");
    assert!(
        stderr.contains("not yet taken into") && stderr.contains("rwv materialize"),
        "the verb must name the file and the repair: {stderr}"
    );
    assert_eq!(
        stderr.matches("not yet taken into").count(),
        1,
        "named once, though the hooks ran between the two passes that read it: {stderr}"
    );
    assert!(weave.is_real_file("Cargo.lock"));
    assert_eq!(
        weave.project_file("Cargo.lock").as_deref(),
        Some(recorded.as_str()),
        "activate must not write the copy of the project it shows"
    );

    let fix = weave.rwv(&["doctor", "--fix"]);

    assert_eq!(
        weave.project_file("Cargo.lock").as_deref(),
        Some("version = 4\n# regenerated\n"),
        "{}",
        String::from_utf8_lossy(&fix.stdout)
    );
    assert!(weave.is_linked("Cargo.lock"));
}

/// It is taken into the project first, and the tool goes on from it there.
#[test]
fn materialize_goes_on_from_a_lock_written_past_its_link() {
    let weave = Weave::new();
    weave.add_cargo_member();
    weave.write_past_the_link("version = 4\n# out of band\n");

    let materialize = weave.rwv(&["materialize"]);

    let stderr = stderr_of(&materialize);
    assert!(materialize.status.success(), "{stderr}");
    assert_eq!(
        weave.project_file("Cargo.lock").as_deref(),
        Some("version = 4\n# out of band\n"),
        "{stderr}"
    );
    assert!(weave.is_linked("Cargo.lock"), "{stderr}");
}

fn assert_routes_to(stderr: &str, token: &str) {
    let routes: Vec<&str> = stderr
        .lines()
        .filter_map(|l| l.strip_prefix("rwv explain "))
        .collect();
    assert_eq!(routes, vec![token], "stderr was:\n{stderr}");
    assert!(
        stderr.ends_with(&format!("\n\nrwv explain {token}\n")),
        "the route line must be the last line, after a blank one, stderr was:\n{stderr}"
    );
}

/// The project copy holds an edit that can be kept nowhere, so the switch is
/// refused until one of the two is chosen.
#[test]
fn activate_refuses_to_switch_away_from_a_changed_lock_that_can_be_kept_nowhere() {
    let weave = Weave::new();
    let init = weave.rwv(&["init", "other", "--history", "linear"]);
    assert!(init.status.success(), "fixture init: {}", stderr_of(&init));
    let back = weave.rwv(&["activate", "demo"]);
    assert!(
        back.status.success(),
        "fixture activate: {}",
        stderr_of(&back)
    );
    weave.add_cargo_member();
    weave.commit_project_file("Cargo.lock");
    weave.write_past_the_link("# the tool's\n");
    std::fs::write(weave.ws.join("projects/demo/Cargo.lock"), "# edited\n").unwrap();
    std::fs::remove_dir_all(weave.ws.join("projects/demo/.git")).unwrap();
    let active = || std::fs::read_to_string(weave.ws.join(".rwv-active")).unwrap();

    let switch = weave.rwv(&["activate", "other"]);
    let stderr = stderr_of(&switch);

    assert!(!switch.status.success(), "{stderr}");
    assert_routes_to(&stderr, "conflicting-root-write");
    assert!(
        stderr.contains("projects/demo/Cargo.lock") && stderr.contains("rwv activate other"),
        "{stderr}"
    );
    assert_eq!(active().trim(), "demo");
    assert!(weave.is_real_file("Cargo.lock"));
    assert_eq!(
        std::fs::read_to_string(weave.ws.join("Cargo.lock")).unwrap(),
        "# the tool's\n"
    );
    assert_eq!(
        weave.project_file("Cargo.lock").as_deref(),
        Some("# edited\n")
    );

    std::fs::remove_file(weave.ws.join("Cargo.lock")).unwrap();
    let switch = weave.rwv(&["activate", "other"]);

    assert!(switch.status.success(), "{}", stderr_of(&switch));
    assert_eq!(active().trim(), "other");
    assert!(!weave.ws.join("Cargo.lock").exists());
    assert_eq!(
        weave.project_file("Cargo.lock").as_deref(),
        Some("# edited\n")
    );
}

fn run_advised_in(weave: &Weave, advised: &str) -> std::process::Output {
    common::run_advised_with_env(
        advised,
        &weave.ws,
        &[("PATH".to_owned(), weave.path.to_string_lossy().into_owned())],
    )
}

/// The notice a verb prints for a lock past its link, then the command it
/// advises, run as printed: the lock is the project's, the link stands, and the
/// verb that printed the notice stays quiet.
#[test]
fn the_advised_command_adopts_a_lock_written_past_its_link_and_silences_the_notice() {
    let weave = Weave::new();
    weave.add_cargo_member();
    weave.write_past_the_link("version = 4\n# regenerated\n");

    let notice = stderr_of(&weave.rwv(&["activate", "demo"]));
    let advised = common::advised_command(&notice, "rwv materialize");
    let ran = run_advised_in(&weave, &advised);

    assert!(ran.status.success(), "`{advised}`: {}", stderr_of(&ran));
    assert_eq!(
        weave.project_file("Cargo.lock").as_deref(),
        Some("version = 4\n# regenerated\n")
    );
    assert!(weave.is_linked("Cargo.lock"));
    let again = weave.rwv(&["activate", "demo"]);
    let said = stderr_of(&again);
    assert_eq!(again.status.code(), Some(0), "{said}");
    assert!(!said.contains("not yet taken into"), "{said}");
    assert_eq!(common::doctor_findings(&weave.ws), Vec::<String>::new());
}
