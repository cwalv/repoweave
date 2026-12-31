//! `rwv activate` and `rwv materialize` write all or nothing, leave what is a
//! person's where it stands, and say by status 3 what they can settle.
#![cfg(unix)]

use super::setter_tool_work_test::{Weave, CONFIG, LIB, LOCK, MAKES_THE_LOCK};
use crate::common;
use common::git_in;
use std::path::PathBuf;

const SHOW: &[&str] = &["activate", "proj"];
const SHOW_OTHER: &[&str] = &["activate", "other"];
const MATERIALIZE: &[&str] = &["materialize"];
const REGENERATE: &[&str] = &["materialize", "--regenerate"];
const CODE: &str = "proj.code-workspace";

impl Weave {
    fn with_another_project() -> Self {
        let weave = Self::new();
        weave.done(&["init", "other", "--history", "linear"]);
        weave.starts();
        weave
    }

    /// With the wrapper that this host has in the config that each weave makes.
    fn with_a_wrapper() -> Self {
        let weave = Self::with_another_project();
        weave.tool("sccache", "");
        weave.done(&[
            "integration",
            "set",
            "cargo-workspace",
            "rustc-wrapper",
            "\"sccache\"",
        ]);
        assert!(weave.text(CONFIG).contains("sccache"));
        weave.starts();
        weave
    }

    fn at_root(&self, name: &str) -> PathBuf {
        self.w.workspace.join(name)
    }

    fn shown(&self) -> String {
        let shown = std::fs::read_to_string(self.at_root(".rwv-active")).unwrap();
        shown.trim().to_owned()
    }

    fn is_linked(&self, name: &str) -> bool {
        let leads = std::fs::read_link(self.at_root(name));
        leads.is_ok_and(|leads| leads.ends_with(format!("projects/proj/{name}")))
    }

    fn text(&self, name: &str) -> String {
        std::fs::read_to_string(self.project().join(name)).unwrap()
    }

    #[track_caller]
    fn leaves(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let said = common::cli::describe(&out);
        assert_eq!(out.status.code(), Some(3), "rwv {args:?}: {said}");
        said
    }

    /// Whether any object of the project's store holds `text`.
    fn store_has(&self, text: &str) -> bool {
        let objects = common::git()
            .args(["cat-file", "--batch-all-objects", "--batch"])
            .current_dir(self.project())
            .output()
            .unwrap();
        assert!(objects.status.success());
        String::from_utf8_lossy(&objects.stdout).contains(text)
    }
}

#[test]
fn a_switch_moves_the_links_and_the_root_shows_the_other_project() {
    let weave = Weave::with_another_project();
    assert!(weave.is_linked(LOCK));
    weave.done(SHOW_OTHER);
    assert_eq!(weave.shown(), "other");
    assert!(weave.at_root(LOCK).symlink_metadata().is_err());
    assert_eq!(weave.starts(), Vec::<String>::new());

    let said = weave.done(SHOW);

    assert_eq!(weave.shown(), "proj");
    assert!(weave.is_linked(LOCK) && weave.is_linked("Cargo.toml"));
    assert_eq!(weave.starts(), ["cargo fetch"], "{said}");
    assert_eq!(weave.git(&["status", "--porcelain"]), "", "{said}");
}

#[test]
fn the_same_project_again_writes_no_entry() {
    let weave = Weave::new();
    for args in [SHOW, MATERIALIZE] {
        let entries = weave.entries();
        let said = weave.done(args);
        assert_eq!(weave.starts(), ["cargo fetch"], "{args:?}: {said}");
        assert_eq!(weave.entries(), entries, "{args:?}: {said}");
    }
}

#[test]
fn a_file_of_a_persons_in_a_links_place_is_status_3_until_it_is_moved() {
    let weave = Weave::with_another_project();
    weave.done(SHOW_OTHER);
    let (stands, moved) = (weave.at_root("Cargo.toml"), weave.at_root("mine.toml"));
    std::fs::write(&stands, "# mine\n").unwrap();

    for args in [SHOW, MATERIALIZE] {
        let said = weave.leaves(args);

        let line = "`Cargo.toml` is not linked";
        assert!(said.contains(line) && said.contains("moved"), "{said}");
        assert_eq!(weave.shown(), "proj");
        assert!(weave.is_linked(LOCK), "{said}");
        assert_eq!(std::fs::read_to_string(&stands).unwrap(), "# mine\n");
    }

    std::fs::rename(&stands, &moved).unwrap();
    weave.done(SHOW);
    assert!(weave.is_linked("Cargo.toml"));
    assert_eq!(std::fs::read_to_string(&moved).unwrap(), "# mine\n");
}

#[test]
fn a_tracked_file_that_each_weave_makes_is_status_3_until_materialize_untracks_it() {
    let weave = Weave::with_a_wrapper();
    weave.git(&["add", "-f", CONFIG]);
    weave.commit_all("tracked");
    let stood = weave.text(CONFIG);

    let said = weave.leaves(SHOW);
    assert!(
        said.contains(CONFIG) && said.contains("rwv materialize"),
        "{said}"
    );
    assert_ne!(weave.git(&["ls-files", CONFIG]), "");

    weave.done(MATERIALIZE);
    assert_eq!(weave.git(&["ls-files", CONFIG]), "");
    assert_eq!(weave.git(&["status", "--porcelain"]), "");
    assert_eq!(weave.text(CONFIG), stood);
    weave.done(SHOW);
}

#[test]
fn a_wrapper_somebody_changed_is_status_3_until_it_is_marked_as_theirs() {
    let weave = Weave::with_a_wrapper();
    let changed = weave.text(CONFIG).replace("sccache", "of-mine");
    std::fs::write(weave.project().join(CONFIG), &changed).unwrap();

    for args in [SHOW, MATERIALIZE] {
        let said = weave.leaves(args);
        assert!(
            said.contains(CONFIG) && said.contains("of-mine"),
            "{args:?}: {said}"
        );
        assert_eq!(weave.text(CONFIG), changed, "{args:?}: {said}");
    }

    let theirs = changed.replace("# managed by rwv\n", "");
    assert_ne!(theirs, changed);
    std::fs::write(weave.project().join(CONFIG), &theirs).unwrap();
    weave.done(SHOW);
    assert_eq!(weave.text(CONFIG), theirs);
}

#[test]
fn what_is_off_and_what_each_weave_makes_leave_the_commit_together() {
    let weave = Weave::with_a_wrapper();
    weave.done(&["integration", "set-enabled", "vscode-workspace", "true"]);
    weave.git(&["add", "-f", CONFIG]);
    weave.commit_all("all of it");
    let [on, off] =
        ["true", "false"].map(|is| format!("[integrations.vscode-workspace]\nenabled = {is}"));
    let manifest = weave.text("rwv.toml");
    assert!(manifest.contains(&on), "{manifest}");
    let manifest = manifest.replace(&on, &off);
    std::fs::write(weave.project().join("rwv.toml"), manifest).unwrap();
    let commits = weave.commits();

    let said = weave.done(MATERIALIZE);

    assert_eq!(weave.commits(), commits + 1, "{said}");
    assert_eq!(weave.git(&["ls-files", CONFIG, CODE]), "", "{said}");
    assert_eq!(weave.git(&["status", "--porcelain"]), "M rwv.toml");
    assert!(weave.text(CONFIG).contains("sccache"));
    assert!(!weave.at_root(CODE).exists() && !weave.project().join(CODE).exists());
}

#[test]
fn a_run_killed_as_its_tool_ran_shows_the_project_whole_and_the_same_line_ends_it() {
    for (args, tool) in [
        (SHOW, "cargo fetch"),
        (MATERIALIZE, "cargo fetch"),
        (REGENERATE, "cargo generate-lockfile"),
    ] {
        let weave = Weave::with_another_project();
        if args == SHOW {
            weave.done(SHOW_OTHER);
        }
        weave.cargo("kill -9 $PPID; sleep 1");
        assert_eq!(weave.run(args).status.code(), None);
        assert_eq!(weave.shown(), "proj");
        assert!(weave.is_linked(LOCK) && weave.is_linked("Cargo.toml"));
        weave.starts();

        weave.cargo(MAKES_THE_LOCK);
        let said = weave.done(args);

        assert_eq!(weave.starts(), [tool], "{args:?}: {said}");
        assert!(weave.lock().contains(LIB), "{args:?}: {said}");
        assert!(weave.is_linked(LOCK), "{args:?}: {said}");
        assert_eq!(weave.git(&["status", "--porcelain"]), "", "{said}");
    }
}

#[test]
fn a_lock_git_ignores_goes_home_and_no_object_has_its_text() {
    for args in [MATERIALIZE, SHOW_OTHER] {
        let weave = Weave::with_another_project();
        weave.cargo("");
        std::fs::write(weave.project().join(".gitignore"), "/Cargo.lock\n").unwrap();
        weave.git(&["rm", "-q", "--cached", LOCK]);
        weave.commit_all("no lock");
        let private = "version = 4\n# from-a-private-registry\n";
        std::fs::remove_file(weave.at_root(LOCK)).unwrap();
        std::fs::write(weave.at_root(LOCK), private).unwrap();

        let said = weave.done(args);

        assert_eq!(weave.lock(), private, "{args:?}: {said}");
        assert!(!weave.at_root(LOCK).is_file() || weave.is_linked(LOCK));
        assert!(!weave.store_has("from-a-private-registry"), "{args:?}");
        assert!(weave.store_has("\"history\"") || weave.store_has("history"));
    }
}

#[test]
fn a_persons_edits_and_marks_stand_through_a_switch_and_a_materialize() {
    let weave = Weave::with_another_project();
    let edited = weave.text("rwv.toml") + "\n# mine\n";
    std::fs::write(weave.project().join("rwv.toml"), &edited).unwrap();
    std::fs::write(weave.project().join("notes"), "marked\n").unwrap();
    weave.git(&["add", "notes"]);
    std::fs::write(weave.project().join("notes"), "later\n").unwrap();
    let own = weave.at_root("own-link");
    std::os::unix::fs::symlink("projects/proj/notes", &own).unwrap();
    let stood = weave.git(&["status", "--porcelain"]);

    for args in [SHOW_OTHER, SHOW, MATERIALIZE] {
        weave.done(args);
        assert_eq!(weave.git(&["status", "--porcelain"]), stood, "{args:?}");
        assert_eq!(weave.text("rwv.toml"), edited, "{args:?}");
        assert_eq!(weave.git(&["show", ":notes"]), "marked", "{args:?}");
        assert!(own.is_symlink(), "{args:?}");
    }
}

#[test]
fn a_repository_with_no_commit_yet_is_shown_and_materialized() {
    let weave = Weave::new();
    let fresh = weave.at_root("projects/fresh");
    std::fs::create_dir_all(&fresh).unwrap();
    git_in(&fresh, &["init", "-q", "-b", "main"]);
    let manifest = "history = \"linear\"\n\n[repositories]\n";
    std::fs::write(fresh.join("rwv.toml"), manifest).unwrap();

    weave.done(&["activate", "fresh"]);

    assert_eq!(weave.shown(), "fresh");
    assert!(weave.at_root(LOCK).symlink_metadata().is_err());
    weave.done(MATERIALIZE);
    weave.done(SHOW);
    assert!(weave.is_linked(LOCK));
}

#[test]
fn a_project_is_shown_though_the_folder_of_a_member_is_missing() {
    let weave = Weave::with_another_project();
    weave.done(SHOW_OTHER);
    let (lib, aside) = (weave.at_root(LIB), weave.at_root("aside"));
    std::fs::rename(&lib, &aside).unwrap();
    let lock = weave.lock();

    let said = weave.done(SHOW);

    assert_eq!(weave.shown(), "proj");
    assert!(
        weave.is_linked(LOCK) && weave.is_linked("Cargo.toml"),
        "{said}"
    );
    assert_eq!(weave.lock(), lock, "{said}");
    assert_eq!(weave.git(&["status", "--porcelain"]), "", "{said}");
    std::fs::rename(&aside, &lib).unwrap();
    weave.done(SHOW);
}
