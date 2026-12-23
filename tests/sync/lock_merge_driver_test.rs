//! The lock merge driver: `rwv lock --merge-driver` as git runs it in merges
//! rwv does not make, what git leaves when it cannot run it, the refusals
//! that hold every verb off an unsettled lock or an unmigrated setup, and the
//! verbs that set it up.
//!
//! Every merge here is a real `git merge`, `git cherry-pick` or `git rebase`
//! in a weave built on disk. `common::git()` puts the `rwv` under test first
//! on `PATH`, so the driver git runs is this build's.

use std::path::{Path, PathBuf};

use repoweave::diagnosis::State;

use crate::common;

const APP: &str = "github/acme/app";
const PROJECT: &str = "proj";

struct Weave {
    _tmp: tempfile::TempDir,
    root: PathBuf,
}

impl Weave {
    /// A weave whose project `proj` lists `app` on `main`, with the lock
    /// merge driver set up and `app` pinned at its first commit.
    fn new() -> Weave {
        let tmp = common::tempdir().unwrap();
        let root = tmp.path().join("ws");
        let weave = Weave { _tmp: tmp, root };
        let app = weave.app();
        std::fs::create_dir_all(&app).unwrap();
        common::git_in(&app, &["init", "-b", "main"]);
        common::git_in(&app, &["commit", "--allow-empty", "-m", "a1"]);

        let project = weave.project();
        std::fs::create_dir_all(&project).unwrap();
        common::git_in(&project, &["init", "-b", "main"]);
        weave.declare("main");
        common::set_up_lock_driver(&project);
        weave.pin(&weave.app_tip());
        common::git_in(&project, &["add", "."]);
        common::git_in(&project, &["commit", "-m", "base"]);
        common::record_trunk(&project);
        std::fs::write(weave.root.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
        weave
    }

    fn app(&self) -> PathBuf {
        self.root.join(APP)
    }

    fn project(&self) -> PathBuf {
        self.root.join("projects").join(PROJECT)
    }

    fn app_tip(&self) -> String {
        common::git_in(self.app(), &["rev-parse", "HEAD"])
    }

    /// A new `app` commit on `branch`, created from `from`.
    fn app_commit(&self, branch: &str, from: &str, message: &str) -> String {
        common::git_in(self.app(), &["checkout", "-q", "-B", branch, from]);
        common::git_in(self.app(), &["commit", "--allow-empty", "-m", message]);
        let tip = self.app_tip();
        common::git_in(self.app(), &["checkout", "-q", "main"]);
        tip
    }

    fn declare(&self, branch: &str) {
        std::fs::write(
            self.project().join("rwv.toml"),
            format!(
                "[repositories.\"{APP}\"]\ntype = \"git\"\nurl = \"https://example.com/acme/app.git\"\nbranch = \"{branch}\"\nrole = \"owned\"\n"
            ),
        )
        .unwrap();
    }

    fn pin(&self, sha: &str) {
        common::fixture_lock(
            &self.project(),
            &[(APP, "https://example.com/acme/app.git", sha)],
        );
    }

    fn project_git(&self, args: &[&str]) -> std::process::Output {
        common::git()
            .args(args)
            .current_dir(self.project())
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@test.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@test.com")
            .output()
            .unwrap()
    }

    /// Commit the working project files on a new branch `name` from `from`.
    fn project_branch(&self, name: &str, from: &str, edit: impl FnOnce(&Weave)) {
        common::git_in(self.project(), &["checkout", "-q", "-b", name, from]);
        edit(self);
        common::git_in(self.project(), &["commit", "-qam", name]);
    }

    fn pinned(&self) -> String {
        let text = std::fs::read_to_string(self.project().join("rwv.lock")).unwrap();
        let lock: serde_json::Value = serde_json::from_str(&text)
            .unwrap_or_else(|e| panic!("rwv.lock does not parse ({e}):\n{text}"));
        lock["repositories"][APP]["version"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn lock_text(&self) -> String {
        std::fs::read_to_string(self.project().join("rwv.lock")).unwrap()
    }

    fn unmerged(&self) -> Vec<String> {
        common::git_in(self.project(), &["diff", "--name-only", "--diff-filter=U"])
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn lock_stages(&self) -> Vec<String> {
        common::git_in(self.project(), &["ls-files", "-s", "--", "rwv.lock"])
            .lines()
            .map(|line| line.split_whitespace().nth(2).unwrap().to_owned())
            .collect()
    }

    fn rwv(&self, args: &[&str]) -> std::process::Output {
        common::rwv()
            .args(args)
            .current_dir(&self.root)
            .output()
            .unwrap()
    }
}

fn path_without_rwv() -> std::ffi::OsString {
    let paths = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|dir| !dir.join("rwv").exists() && !dir.join("rwv.exe").exists())
        .collect::<Vec<_>>();
    std::env::join_paths(paths).unwrap()
}

// ---------------------------------------------------------------------------
// The driver's arms, through a real merge
// ---------------------------------------------------------------------------

#[test]
fn a_pin_one_side_moved_merges_to_that_side() {
    let weave = Weave::new();
    let a2 = weave.app_commit("main", "main", "a2");
    weave.project_branch("feat", "main", |w| w.pin(&a2));
    common::git_in(weave.project(), &["checkout", "-q", "main"]);
    std::fs::write(weave.project().join("notes"), "n\n").unwrap();
    common::git_in(weave.project(), &["add", "notes"]);
    common::git_in(weave.project(), &["commit", "-qm", "notes"]);

    let out = weave.project_git(&["merge", "--no-edit", "feat"]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(weave.pinned(), a2);
}

#[test]
fn a_pin_both_sides_moved_alike_merges_to_it() {
    let weave = Weave::new();
    let a2 = weave.app_commit("main", "main", "a2");
    weave.project_branch("feat", "main", |w| {
        w.pin(&a2);
        std::fs::write(w.project().join("feat-file"), "f\n").unwrap();
        common::git_in(w.project(), &["add", "feat-file"]);
    });
    weave.project_branch("other", "main", |w| w.pin(&a2));

    let out = weave.project_git(&["merge", "--no-edit", "feat"]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(weave.pinned(), a2);
}

#[test]
fn a_member_one_side_added_takes_that_sides_pin() {
    let weave = Weave::new();
    let base = weave.app_tip();
    weave.project_branch("feat", "main", |w| {
        let mut manifest = std::fs::read_to_string(w.project().join("rwv.toml")).unwrap();
        manifest.push_str(
            "\n[repositories.\"github/acme/lib\"]\ntype = \"git\"\nurl = \"https://example.com/acme/lib.git\"\nbranch = \"main\"\nrole = \"owned\"\n",
        );
        std::fs::write(w.project().join("rwv.toml"), manifest).unwrap();
        common::fixture_lock(
            &w.project(),
            &[
                (APP, "https://example.com/acme/app.git", &base),
                ("github/acme/lib", "https://example.com/acme/lib.git", &"c".repeat(40)),
            ],
        );
    });
    weave.project_branch("other", "main", |w| {
        std::fs::write(w.project().join("notes"), "n\n").unwrap();
        common::git_in(w.project(), &["add", "notes"]);
    });

    let out = weave.project_git(&["merge", "--no-edit", "feat"]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let lock: serde_json::Value = serde_json::from_str(&weave.lock_text()).unwrap();
    assert_eq!(
        lock["repositories"]["github/acme/lib"]["version"],
        "c".repeat(40)
    );
    assert_eq!(weave.pinned(), base);
}

/// `git merge feat` in `other` stopped on `rwv.lock` alone, whose one region
/// in conflict holds each of `marked`, and the driver said `asked`.
fn assert_the_merge_asks(weave: &Weave, asked: &str, marked: &[&str]) {
    let out = weave.project_git(&["merge", "--no-edit", "feat"]);
    let said = common::cli::describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains(&format!("{APP}: {asked}")), "{said}");
    assert_eq!(weave.unmerged(), ["rwv.lock"], "{said}");
    let text = weave.lock_text();
    assert_eq!(text.matches("<<<<<<< ").count(), 1, "{text}");
    for marked in marked {
        assert!(text.contains(marked), "{marked} is not in\n{text}");
    }
    common::cli::refused(&weave.rwv(&["lock"]), State::EditsLockUnresolved);
}

#[test]
fn a_member_one_side_put_on_another_branch_and_the_other_moved_is_asked() {
    let weave = Weave::new();
    let base = weave.app_tip();
    let on_main = weave.app_commit("main", "main", "a2");
    let on_dev = weave.app_commit("dev", &base, "d1");
    weave.project_branch("feat", "main", |w| {
        w.declare("dev");
        w.pin(&on_dev);
    });
    weave.project_branch("other", "main", |w| w.pin(&on_main));
    assert_the_merge_asks(
        &weave,
        "on another branch or url on one side",
        &[&on_dev, &on_main],
    );
}

/// git runs the driver only where both sides changed `rwv.lock`, so this side
/// changes another member's pin too.
#[test]
fn a_branch_one_side_set_at_the_pin_it_had_is_asked_against_the_others_move() {
    const LIB: &str = "github/acme/lib";
    let weave = Weave::new();
    let base = weave.app_tip();
    let on_main = weave.app_commit("main", "main", "a2");
    weave.project_branch("feat", "main", |w| w.pin(&on_main));
    weave.project_branch("other", "main", |w| {
        w.declare("dev");
        let toml = w.project().join("rwv.toml");
        let listed = std::fs::read_to_string(&toml).unwrap();
        let lib = listed.replace(APP, LIB).replace("app.git", "lib.git");
        std::fs::write(&toml, format!("{listed}\n{lib}")).unwrap();
        common::fixture_lock(
            &w.project(),
            &[
                (APP, "https://example.com/acme/app.git", &base),
                (LIB, "https://example.com/acme/lib.git", &"c".repeat(40)),
            ],
        );
    });
    assert_the_merge_asks(
        &weave,
        "on another branch or url on one side",
        &[&base, &on_main],
    );
}

#[test]
fn a_pin_taken_back_on_one_side_and_moved_on_on_the_other_is_asked_whichever_side_merges() {
    for taken_back_here in [true, false] {
        let weave = Weave::new();
        let first = weave.app_tip();
        let second = weave.app_commit("main", "main", "a2");
        let third = weave.app_commit("main", "main", "a3");
        weave.pin(&second);
        common::git_in(weave.project(), &["commit", "-qam", "a2 pinned"]);
        let (theirs, ours) = match taken_back_here {
            true => (&third, &first),
            false => (&first, &third),
        };
        weave.project_branch("feat", "main", |w| w.pin(theirs));
        weave.project_branch("other", "main", |w| w.pin(ours));
        assert_the_merge_asks(&weave, "taken back on one side", &[&first, &third]);
    }
}

#[test]
fn a_member_removed_on_one_side_and_moved_on_the_other_is_asked() {
    let weave = Weave::new();
    let moved = weave.app_commit("main", "main", "a2");
    weave.project_branch("feat", "main", |w| w.pin(&moved));
    weave.project_branch("other", "main", |w| {
        std::fs::write(w.project().join("rwv.toml"), "[repositories]\n").unwrap();
        common::fixture_lock(&w.project(), &[]);
    });
    assert_the_merge_asks(&weave, "removed on one side", &[&moved]);
}

#[test]
fn a_pin_diverged_under_one_branch_is_left_conflicted_with_both_pins_marked() {
    let weave = Weave::new();
    let base = weave.app_tip();
    let ours = weave.app_commit("main", "main", "a2");
    let theirs = weave.app_commit("side", &base, "a3");
    weave.project_branch("feat", "main", |w| w.pin(&theirs));
    weave.project_branch("other", "main", |w| w.pin(&ours));

    let out = weave.project_git(&["merge", "--no-edit", "feat"]);
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(weave.lock_stages(), ["1", "2", "3"]);
    let text = weave.lock_text();
    assert!(text.starts_with("<<<<<<< "), "{text}");
    assert!(text.contains(&ours) && text.contains(&theirs), "{text}");

    let status = weave.rwv(&["status"]);
    common::cli::refused(&status, State::EditsLockUnresolved);
    let lock = weave.rwv(&["lock"]);
    common::cli::refused(&lock, State::EditsLockUnresolved);
}

#[test]
fn a_copy_whose_sides_are_not_two_heads_leaves_a_diverged_pin_conflicted() {
    let weave = Weave::new();
    let base = weave.app_tip();
    let ours = weave.app_commit("main", "main", "a2");
    let theirs = weave.app_commit("dev", &base, "d1");
    weave.project_branch("feat", "main", |w| {
        w.declare("dev");
        w.pin(&theirs);
    });
    weave.project_branch("other", "main", |w| w.pin(&ours));

    let out = weave.project_git(&["cherry-pick", "feat"]);
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(
        weave.lock_stages(),
        ["1", "2", "3"],
        "a cherry-pick names no two heads, so which branch the result keeps is not known \
         and no side is taken"
    );
    assert!(weave.lock_text().starts_with("<<<<<<< "));
}

/// Merge `feat`, which moved `app`, into `other`, which moved it elsewhere,
/// with `path` as the `PATH` the driver's shell finds `rwv` on.
fn merge_with_path(weave: &Weave, path: std::ffi::OsString) -> std::process::Output {
    common::git()
        .args(["merge", "--no-edit", "feat"])
        .current_dir(weave.project())
        .env("PATH", path)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@test.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@test.com")
        .output()
        .unwrap()
}

fn both_sides_moved_app() -> (Weave, String, String) {
    let weave = Weave::new();
    let theirs = weave.app_commit("main", "main", "a2");
    let ours = "d".repeat(40);
    weave.project_branch("feat", "main", |w| w.pin(&theirs));
    weave.project_branch("other", "main", |w| w.pin(&ours));
    (weave, ours, theirs)
}

#[test]
fn a_driver_that_finds_no_rwv_leaves_both_pins_marked_and_no_verb_reads_the_lock() {
    let (weave, ours, theirs) = both_sides_moved_app();
    let out = merge_with_path(&weave, path_without_rwv());
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(weave.lock_stages(), ["1", "2", "3"]);
    let text = weave.lock_text();
    let marks: Vec<&str> = text
        .lines()
        .filter(|line| ["<<<<<<<", "=======", ">>>>>>>"].contains(&&line[..line.len().min(7)]))
        .collect();
    assert_eq!(
        marks,
        ["<<<<<<< yours", "=======", ">>>>>>> incoming"],
        "{text}"
    );
    assert!(text.contains(&ours) && text.contains(&theirs), "{text}");
    for args in [&["status"][..], &["lock"], &["lock", "--commit"], &["log"]] {
        common::cli::refused(&weave.rwv(args), State::EditsLockUnresolved);
    }
}

#[test]
fn a_driver_whose_rwv_stops_before_it_writes_leaves_both_pins_marked() {
    let (weave, ours, theirs) = both_sides_moved_app();
    let stub = weave.root.parent().unwrap().join("stub");
    std::fs::create_dir_all(&stub).unwrap();
    std::fs::write(stub.join("rwv"), "#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let runs = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(stub.join("rwv"), runs).unwrap();
    }
    let rest = path_without_rwv();
    let path = std::iter::once(stub).chain(std::env::split_paths(&rest));
    let out = merge_with_path(&weave, std::env::join_paths(path).unwrap());
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    let text = weave.lock_text();
    assert!(text.contains("<<<<<<< yours"), "{text}");
    assert!(text.contains(&ours) && text.contains(&theirs), "{text}");
}

// ---------------------------------------------------------------------------
// Setup and migration
// ---------------------------------------------------------------------------

/// Leave `weave`'s project on the setup an earlier release wrote.
fn unmigrate(weave: &Weave) {
    std::fs::write(
        weave.project().join(".gitattributes"),
        "*.png binary\nrwv.lock merge=rwv-ours\n",
    )
    .unwrap();
    common::git_in(weave.project(), &["add", ".gitattributes"]);
    common::git_in(
        weave.project(),
        &["commit", "-qm", "the old attribute line"],
    );
    common::git_in(
        weave.project(),
        &["config", "--unset", "merge.rwv-lock.driver"],
    );
    common::git_in(
        weave.project(),
        &["config", "merge.rwv-ours.driver", "true"],
    );
}

#[test]
fn an_old_setup_refuses_every_lock_writing_verb_before_anything_is_written() {
    let weave = Weave::new();
    unmigrate(&weave);
    let head = common::git_in(weave.project(), &["rev-parse", "HEAD"]);
    let lock = weave.lock_text();

    for args in [
        &["lock"][..],
        &["lock", "--commit"],
        &["member", "pin", APP, "HEAD", "--commit"],
        &["branch", "create", "feat-x"],
        &["sync"],
        &["pull"],
        &["update", "--remote"],
    ] {
        let out = weave.rwv(args);
        let said = common::cli::refused(&out, repoweave::refusal::RefusalKind::Unmigrated);
        assert!(said.contains("unmigrated lock-driver"), "{said}");
        assert_eq!(
            common::git_in(weave.project(), &["rev-parse", "HEAD"]),
            head,
            "{args:?} wrote the project repo"
        );
        assert_eq!(weave.lock_text(), lock, "{args:?} wrote the lock");
    }

    let refused = weave.rwv(&["lock"]);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    let advised = stderr
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("rwv doctor"))
        .unwrap_or_else(|| panic!("no migration is printed:\n{stderr}"));
    assert_eq!(advised, "rwv doctor --migrate");
    assert!(common::run_advised(advised, &weave.root).status.success());
    let lock = weave.rwv(&["lock"]);
    assert!(lock.status.success(), "{}", common::cli::describe(&lock));
}

#[test]
fn doctor_reports_the_old_setup_and_migrate_commits_only_the_attribute_line() {
    let weave = Weave::new();
    unmigrate(&weave);
    std::fs::write(
        weave.project().join(".gitattributes"),
        "*.png binary\nrwv.lock merge=rwv-ours\n*.jpg binary\n",
    )
    .unwrap();
    let findings = common::doctor_findings(&weave.root);
    assert!(
        findings
            .iter()
            .any(|f| f.starts_with("unmigrated lock-driver")),
        "not reported: {findings:?}"
    );
    assert!(
        !findings
            .iter()
            .any(|f| f.starts_with("missing-lock-merge-driver")),
        "an old setup is not also a missing one: {findings:?}"
    );
    std::fs::write(weave.project().join("staged.txt"), "s\n").unwrap();
    common::git_in(weave.project(), &["add", "staged.txt"]);
    let before = common::git_in(weave.project(), &["rev-parse", "HEAD"]);

    let fix = weave.rwv(&["doctor", "--fix"]);
    assert!(!fix.status.success(), "--fix migrates nothing");
    let before_commit = common::git_in(weave.project(), &["rev-parse", "HEAD"]);
    assert_eq!(before_commit, before, "--fix wrote nothing");
    let fix = weave.rwv(&["doctor", "--migrate"]);
    assert!(fix.status.success(), "{}", common::cli::describe(&fix));

    let changed = common::git_in(
        weave.project(),
        &["diff", "--name-only", &format!("{before}..HEAD")],
    );
    assert_eq!(
        changed.trim(),
        ".gitattributes",
        "the commit holds only the line"
    );
    assert_eq!(
        common::git_in(weave.project(), &["diff", "--cached", "--name-only"]),
        "staged.txt",
        "what else was staged stays staged"
    );
    let parent = common::git_in(weave.project(), &["rev-parse", "HEAD~1"]);
    assert_eq!(parent, before, "one commit");
    assert_eq!(
        common::git_in(weave.project(), &["show", "HEAD:.gitattributes"]),
        "*.png binary\nrwv.lock merge=rwv-lock"
    );
    assert_eq!(
        std::fs::read_to_string(weave.project().join(".gitattributes")).unwrap(),
        "*.png binary\n*.jpg binary\nrwv.lock merge=rwv-lock\n",
        "the working file keeps its other edit, uncommitted"
    );
    assert_eq!(
        common::git_in(
            weave.project(),
            &["config", "--get", "merge.rwv-lock.driver"]
        ),
        common::LOCK_DRIVER_COMMAND
    );
    assert!(
        !common::doctor_findings(&weave.root)
            .iter()
            .any(|f| f.starts_with("missing-lock-merge-driver")),
        "doctor --migrate converges"
    );
}

#[test]
fn lock_driver_migration() {
    let weave = Weave::new();
    let a2 = weave.app_commit("main", "main", "a2");
    weave.project_branch("feat", "main", |w| w.pin(&a2));
    common::git_in(weave.project(), &["checkout", "-q", "main"]);
    unmigrate(&weave);

    common::cli::refused(
        &weave.rwv(&["lock", "--commit"]),
        repoweave::refusal::RefusalKind::Unmigrated,
    );
    assert!(weave.rwv(&["doctor", "--migrate"]).status.success());

    let out = weave.project_git(&["merge", "--no-edit", "feat"]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(weave.pinned(), a2, "the pins merged three-way");

    common::git_in(weave.project(), &["reset", "-q", "--hard", "HEAD~1"]);
    let a3 = weave.app_commit("main", "main", "a3");
    weave.project_branch("ahead", "feat", |w| w.pin(&a3));
    weave.project_branch("ours", "main", |w| w.pin(&a2));
    let out = common::git()
        .args(["merge", "--no-edit", "ahead"])
        .current_dir(weave.project())
        .env("PATH", path_without_rwv())
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@test.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@test.com")
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "the driver would settle this merge on a3; without it git must not either: {}",
        common::cli::describe(&out)
    );
    assert_eq!(
        weave.lock_stages(),
        ["1", "2", "3"],
        "git's ordinary conflict"
    );
    common::cli::refused(&weave.rwv(&["lock"]), State::EditsLockUnresolved);
}

#[test]
fn the_command_an_earlier_release_defined_is_refused_and_migrate_rewrites_it() {
    let weave = Weave::new();
    common::git_in(
        weave.project(),
        &[
            "config",
            "merge.rwv-lock.driver",
            "rwv lock --merge-driver %O %A %B",
        ],
    );
    let head = common::git_in(weave.project(), &["rev-parse", "HEAD"]);
    let findings = common::doctor_findings(&weave.root);
    assert!(
        findings
            .iter()
            .any(|f| f.starts_with("unmigrated lock-driver")),
        "{findings:?}"
    );
    common::cli::refused(
        &weave.rwv(&["lock"]),
        repoweave::refusal::RefusalKind::Unmigrated,
    );

    let migrated = weave.rwv(&["doctor", "--migrate"]);
    assert!(
        migrated.status.success(),
        "{}",
        common::cli::describe(&migrated)
    );
    assert_eq!(
        common::git_in(
            weave.project(),
            &["config", "--get", "merge.rwv-lock.driver"]
        ),
        common::LOCK_DRIVER_COMMAND
    );
    assert_eq!(
        common::git_in(weave.project(), &["rev-parse", "HEAD"]),
        head,
        "the declaration was current, so nothing is committed"
    );
    assert!(weave.rwv(&["lock"]).status.success());
}

#[test]
fn init_sets_the_driver_up_and_a_linked_worktree_needs_nothing_more() {
    let tmp = common::tempdir().unwrap();
    let root = tmp.path().join("ws");
    std::fs::create_dir_all(&root).unwrap();
    let out = common::rwv()
        .args(["init", "web", "--history", "linear"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let project = root.join("projects/web");
    assert_eq!(
        common::git_in(&project, &["show", "HEAD:.gitattributes"]),
        common::LOCK_DRIVER_ATTRIBUTE.trim_end(),
        "init's first commit holds the line"
    );
    assert_eq!(
        common::git_in(&project, &["config", "--get", "merge.rwv-lock.driver"]),
        common::LOCK_DRIVER_COMMAND
    );
    assert!(
        !common::doctor_findings(&root)
            .iter()
            .any(|f| f.starts_with("missing-lock-merge-driver")),
        "a new project starts set up"
    );

    let linked = tmp.path().join("linked");
    common::git_in(
        &project,
        &["worktree", "add", "-b", "other", linked.to_str().unwrap()],
    );
    assert_eq!(
        common::git_in(&linked, &["config", "--get", "merge.rwv-lock.driver"]),
        common::LOCK_DRIVER_COMMAND
    );
}

fn bare_project(tmp: &Path, name: &str, attributes: Option<&str>) -> PathBuf {
    let bare = tmp.join(format!("{name}.git"));
    common::git_in(
        tmp,
        &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
    );
    let work = tmp.join(format!("{name}-work"));
    common::git_in(
        tmp,
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            work.to_str().unwrap(),
        ],
    );
    std::fs::write(work.join("rwv.toml"), "[repositories]\n").unwrap();
    if let Some(text) = attributes {
        std::fs::write(work.join(".gitattributes"), text).unwrap();
    }
    common::git_in(&work, &["add", "."]);
    common::git_in(&work, &["commit", "-qm", "project source"]);
    common::git_in(&work, &["push", "-q", "origin", "main"]);
    bare
}

#[test]
fn clone_defines_the_driver_whatever_the_project_declares() {
    for (name, attributes, expected) in [
        ("declared", Some(common::LOCK_DRIVER_ATTRIBUTE), None),
        (
            "undeclared",
            None,
            Some("missing-lock-merge-driver attribute-absent"),
        ),
    ] {
        let tmp = common::tempdir().unwrap();
        let root = tmp.path().join("ws");
        std::fs::create_dir_all(&root).unwrap();
        let bare = bare_project(tmp.path(), name, attributes);
        let out = common::rwv()
            .args(["clone", &common::file_url(&bare)])
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", common::cli::describe(&out));
        let project = root.join("projects").join(name);
        assert_eq!(
            common::git_in(&project, &["config", "--get", "merge.rwv-lock.driver"]),
            common::LOCK_DRIVER_COMMAND
        );
        let findings: Vec<String> = common::doctor_findings(&root)
            .into_iter()
            .filter(|f| f.starts_with("missing-lock-merge-driver"))
            .collect();
        match expected {
            None => assert!(findings.is_empty(), "{name}: {findings:?}"),
            Some(finding) => assert!(
                findings.iter().any(|f| f.starts_with(finding)),
                "{name}: {findings:?}"
            ),
        }
    }
}

#[test]
fn the_driver_run_by_hand_with_files_that_are_not_there_refuses_naming_its_form() {
    let tmp = common::tempdir().unwrap();
    let out = common::rwv()
        .args(["lock", "--merge-driver", "no-base", "no-ours", "no-theirs"])
        .current_dir(tmp.path())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        common::cli::describe(&out)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("no-base") && stderr.contains("the command a VCS runs to merge rwv.lock"),
        "{stderr}"
    );
    let two = common::rwv()
        .args(["lock", "--merge-driver", "a", "b"])
        .current_dir(tmp.path())
        .output()
        .unwrap();
    assert_eq!(two.status.code(), Some(2), "clap refuses a wrong count");
}

#[test]
fn a_clone_of_a_project_with_a_legacy_attribute_is_reported_and_doctor_migrate_clears_it() {
    let tmp = common::tempdir().unwrap();
    let root = tmp.path().join("ws");
    std::fs::create_dir_all(root.join("projects")).unwrap();
    let bare = bare_project(tmp.path(), "legacy", Some("rwv.lock merge=rwv-ours\n"));
    let out = common::rwv()
        .args(["clone", &common::file_url(&bare)])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let reported = |root: &std::path::Path| {
        common::doctor_findings(root)
            .iter()
            .any(|f| f.starts_with("unmigrated lock-driver"))
    };
    assert!(reported(&root));

    let fixed = common::rwv()
        .args(["doctor", "--migrate"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(fixed.status.success(), "{}", common::cli::describe(&fixed));

    assert!(!reported(&root));
    assert_eq!(
        common::git_in(
            root.join("projects/legacy"),
            &["show", "HEAD:.gitattributes"]
        ),
        "rwv.lock merge=rwv-lock"
    );
}

#[test]
fn land_onto_an_unmigrated_target_names_the_migration_that_reaches_it_from_the_workweave() {
    let tmp = common::tempdir().unwrap();
    let root = tmp.path().join("ws");
    std::fs::create_dir_all(&root).unwrap();
    let rwv_in =
        |dir: &Path, args: &[&str]| common::rwv().args(args).current_dir(dir).output().unwrap();
    let out = rwv_in(&root, &["init", "web", "--history", "linear"]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let out = rwv_in(&root, &["lock", "--commit"]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let out = rwv_in(&root, &["workweave", "create", "w"]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let workweave = tmp.path().join(".workweaves/web--w");
    for project in [root.join("projects/web"), workweave.join("projects/web")] {
        std::fs::write(project.join(".gitattributes"), "rwv.lock merge=rwv-ours\n").unwrap();
        common::git_in(&project, &["commit", "-qam", "the old attribute line"]);
    }
    let refused = rwv_in(&workweave, &["land"]);
    common::cli::refused(&refused, repoweave::refusal::RefusalKind::Unmigrated);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    let advised = stderr
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("rwv doctor"))
        .unwrap_or_else(|| panic!("the migration is not named:\n{stderr}"));
    assert_eq!(advised, "rwv doctor --migrate");
    assert!(common::run_advised(advised, &workweave).status.success());
    assert_eq!(
        common::git_in(root.join("projects/web"), &["show", "HEAD:.gitattributes"]),
        "rwv.lock merge=rwv-lock",
        "the migration from the workweave reached the primary's checkout too"
    );
    let landed = rwv_in(&workweave, &["land"]);
    assert!(
        !String::from_utf8_lossy(&landed.stderr).contains("missing-lock-merge-driver"),
        "{}",
        common::cli::describe(&landed)
    );
}

#[test]
fn the_finding_reads_the_attribute_in_force_and_fix_puts_the_line_where_it_wins() {
    let weave = Weave::new();
    let attributes = weave.project().join(".gitattributes");
    std::fs::write(
        &attributes,
        format!(
            "{}*.lock merge=union\n*.png binary\n",
            common::LOCK_DRIVER_ATTRIBUTE
        ),
    )
    .unwrap();
    common::git_in(
        weave.project(),
        &["commit", "-qam", "a later line outranks"],
    );
    let reported = |weave: &Weave| {
        common::doctor_findings(&weave.root)
            .iter()
            .any(|f| f.starts_with("missing-lock-merge-driver attribute-absent"))
    };
    assert!(
        reported(&weave),
        "the line is there, the driver is not in force"
    );
    common::cli::refused(
        &weave.rwv(&["lock"]),
        State::MissingLockMergeDriverAttributeAbsent,
    );

    let fix = weave.rwv(&["doctor", "--fix"]);
    assert!(fix.status.success(), "{}", common::cli::describe(&fix));

    assert!(!reported(&weave), "the fix put the line where it wins");
    assert_eq!(
        common::git_in(weave.project(), &["show", "HEAD:.gitattributes"]),
        "*.lock merge=union\n*.png binary\nrwv.lock merge=rwv-lock"
    );
    assert!(weave.rwv(&["lock"]).status.success());
}

#[test]
fn doctor_migrate_never_reports_migrated_while_an_outranking_definition_keeps_the_finding() {
    let weave = Weave::new();
    common::git_in(
        weave.project(),
        &["config", "extensions.worktreeConfig", "true"],
    );
    common::git_in(
        weave.project(),
        &[
            "config",
            "--worktree",
            "merge.rwv-lock.driver",
            "mytool %O %A %B",
        ],
    );
    let out = weave.rwv(&["doctor", "--migrate"]);
    let printed = common::cli::describe(&out);
    assert!(!printed.contains("[migrated] lock-driver"), "{printed}");
    assert!(
        printed.contains("rwv.lock's merge driver is still defined otherwise"),
        "{printed}"
    );
}

#[test]
fn doctor_fix_never_reports_fixed_while_an_outranking_attribute_keeps_the_finding() {
    let weave = Weave::new();
    let info = weave.project().join(".git/info");
    std::fs::create_dir_all(&info).unwrap();
    std::fs::write(info.join("attributes"), "rwv.lock merge=union\n").unwrap();
    std::fs::write(
        weave.project().join(".gitattributes"),
        "rwv.lock merge=rwv-ours\n",
    )
    .unwrap();
    common::git_in(
        weave.project(),
        &["commit", "-qam", "the old attribute line"],
    );
    let out = weave.rwv(&["doctor", "--fix"]);
    let printed = common::cli::describe(&out);
    assert!(
        !printed.contains("[fixed] core: set up the lock merge driver"),
        "{printed}"
    );
    assert!(
        !printed.contains("[fixed] core: wrote the lock merge driver"),
        "{printed}"
    );
    assert!(
        printed.contains("rwv.lock is still assigned another merge driver"),
        "{printed}"
    );
}
