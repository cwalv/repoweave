//! `rwv update` puts every member where it belongs in one go: those that can't come
//! along are named and the others move, and what is a person's stays.

use std::path::{Path, PathBuf};

use super::branch_create_whole_test::{write, Weave, APP, LIB, PROJECT};
use crate::common;
use common::{cli::describe, git_in};

const OWN_BRANCH: &str = "p--w";

fn head(dir: &Path) -> String {
    git_in(dir, &["rev-parse", "HEAD"])
}

impl Weave {
    fn members(&self) -> [PathBuf; 2] {
        [self.at.join(APP), self.lib()]
    }

    /// Both members a commit behind their pins, each of which brings `new.txt`.
    fn with_both_behind() -> Self {
        let weave = Self::new();
        for dir in weave.members() {
            write(&dir, "new.txt", "brought\n");
            git_in(&dir, &["add", "-A"]);
            git_in(&dir, &["commit", "-qm", "a new file"]);
            git_in(&dir, &["push", "-q", "origin", "main"]);
        }
        weave.done(&["lock", "--commit"]);
        for dir in weave.members() {
            git_in(&dir, &["reset", "-q", "--hard", "HEAD~1"]);
        }
        weave
    }

    /// In a workweave `w`, and the second member has no checkout there any more, nor a
    /// record of one.
    fn in_a_workweave_without_lib(create: &[&str]) -> Self {
        let mut weave = Self::new();
        weave.done(&["branch", "create", "feat"]);
        weave.done(&["switch", "main"]);
        weave.done(&[&["workweave", "create", "w"], create].concat());
        let clone = weave.lib();
        weave.goes_into("w");
        weave.loses_lib(&clone);
        weave
    }

    fn loses_lib(&self, clone: &Path) {
        let at = self.lib();
        git_in(clone, &["worktree", "remove", at.to_str().unwrap()]);
    }

    fn clone_of_lib(&self) -> PathBuf {
        let common = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        PathBuf::from(git_in(self.at.join(APP), &common))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("lib")
    }

    fn drops_the_pin_of_lib(&self) {
        let lock = self.project().join("rwv.lock");
        let text = std::fs::read_to_string(&lock).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
        let pins = value["repositories"].as_object_mut().unwrap();
        pins.remove(LIB).unwrap();
        let text = serde_json::to_string_pretty(&value).unwrap();
        // raw lock bytes: the lock rwv wrote, less one entry.
        std::fs::write(&lock, text + "\n").unwrap();
        git_in(self.project(), &["commit", "-qam", "no pin"]);
    }
}

#[cfg(unix)]
#[test]
fn an_update_killed_midway_is_whole_or_not_done_with_the_next_command() {
    let mut halfway = 0;
    for killed_in in [APP, LIB] {
        let weave = Weave::with_both_behind();
        let pinned = |weave: &Weave| weave.members().map(|dir| dir.join("new.txt").exists());
        write(&weave.lib(), "mine.txt", "mine\n");

        super::branch_create_whole_test::killed_once_a_branch_moved_in(
            &weave,
            &weave.at.join(killed_in),
            &["update"],
        );

        let tips = weave.members().map(|dir| head(&dir));
        let pins = weave
            .members()
            .map(|dir| git_in(dir, &["rev-parse", "origin/main"]));
        halfway += usize::from((tips[0] == pins[0]) != (tips[1] == pins[1]));
        let said = weave.done(&["status"]) + &weave.done(&["lock"]);
        assert!(said.contains("was cut short and"), "{killed_in}: {said}");
        let [app, lib] = pinned(&weave);
        assert_eq!(app, lib, "{said}");
        let mine = git_in(weave.lib(), &["status", "--porcelain"]);
        assert_eq!(mine, "?? mine.txt", "{said}");

        let said = weave.done(&["update"]);

        assert_eq!(pinned(&weave), [true, true], "{said}");
        weave.is_on("main", &said);
    }
    assert!(halfway > 0);
}

#[test]
fn an_edit_that_a_move_does_not_touch_goes_along_with_it() {
    let weave = Weave::with_both_behind();
    let lib = weave.lib();
    git_in(&lib, &["switch", "-q", "--detach"]);
    write(&lib, "README", "a person's\n");

    let said = weave.done(&["update"]);

    weave.is_on("main", &said);
    assert!(lib.join("new.txt").exists(), "{said}");
    let text = std::fs::read_to_string(lib.join("README")).unwrap();
    assert_eq!(text, "a person's\n", "{said}");
}

#[test]
fn a_member_with_an_edit_in_the_way_stays_named_with_3_and_the_others_move() {
    let weave = Weave::with_both_behind();
    let [app, lib] = weave.members();
    let stood = head(&lib);
    write(&lib, "new.txt", "a person's\n");

    let out = weave.run(&["update", "--json"]);

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(3), "{said}");
    assert!(app.join("new.txt").exists(), "{said}");
    assert_eq!(head(&lib), stood, "{said}");
    let text = std::fs::read_to_string(lib.join("new.txt")).unwrap();
    assert_eq!(text, "a person's\n", "{said}");
    let answer: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let judged = answer["judged"].as_array().unwrap();
    let failed = answer["outcomes"].as_array().unwrap().iter();
    let failed = failed.filter(|it| it["status"] == "failed");
    let named: Vec<_> = judged.iter().chain(failed).map(|it| &it["path"]).collect();
    assert_eq!(named, [LIB], "{said}");
    assert!(said.contains("\n    rwv update"), "{said}");

    std::fs::remove_file(lib.join("new.txt")).unwrap();
    let said = weave.done(&["update"]);
    assert!(lib.join("new.txt").exists(), "{said}");
}

#[test]
fn a_workspace_with_a_member_left_for_an_edit_is_noted_as_aligned() {
    let weave = Weave::new();
    let lib = weave.lib();
    weave.done(&["branch", "create", "feat"]);
    write(&lib, "README", "of feat\n");
    git_in(&lib, &["commit", "-qam", "of feat"]);
    weave.done(&["lock", "--commit"]);
    write(&lib, "README", "a person's\n");
    git_in(weave.project(), &["switch", "-q", "main"]);

    let said = weave.ends_in_3(&["update"]);

    assert_eq!(weave.on(), ["main", "main", "feat"], "{said}");
    let said = weave.done(&["status"]);
    assert!(
        said.contains(&format!("projects/{PROJECT} aligned for main")),
        "{said}"
    );
}

#[test]
fn a_clone_that_nobody_gives_is_named_with_3_and_the_others_move() {
    let weave = Weave::with_both_behind();
    let [app, lib] = weave.members();
    let url = git_in(&lib, &["remote", "get-url", "origin"]);
    let gone = Path::new(&url).with_extension("away");
    std::fs::rename(&url, &gone).unwrap();
    std::fs::remove_dir_all(&lib).unwrap();

    let said = weave.ends_in_3(&["update"]);

    assert!(app.join("new.txt").exists(), "{said}");
    assert!(
        said.contains(&format!("left without a checkout: {LIB}")),
        "{said}"
    );
    std::fs::rename(&gone, &url).unwrap();
    let said = weave.done(&["update"]);
    assert!(lib.join("new.txt").exists(), "{said}");
}

#[cfg(unix)]
#[test]
fn a_ctrl_c_between_two_clones_leaves_the_one_that_came_and_the_same_line_brings_the_other() {
    let weave = Weave::with_both_behind();
    let members = weave.members();
    let url = git_in(&members[1], &["remote", "get-url", "origin"]);
    let pins = members
        .each_ref()
        .map(|dir| git_in(dir, &["rev-parse", "origin/main"]));
    for dir in &members {
        std::fs::remove_dir_all(dir).unwrap();
    }
    let tmp = common::tempdir().unwrap();
    let stops = format!(
        "case \" $* \" in *\" clone \"*\"{url}\"*)\n  for at; do :; done\n  \
         mkdir -p \"$at/.git\"\n  kill -INT $PPID\n  sleep 1\n  exit 1;;\nesac"
    );
    let path = super::member_add_test::stands_in_for(&tmp.path().join("bin"), "git", &stops);

    let mut cmd = common::rwv_std();
    cmd.args(["update", "-j", "1"]).current_dir(&weave.at);
    let out = cmd.env("PATH", path).output().unwrap();

    let said = describe(&out);
    assert_eq!(out.status.code(), None, "{said}");
    assert_eq!(head(&members[0]), pins[0], "{said}");
    assert!(!members[1].exists(), "{said}");

    let said = weave.done(&["update"]);

    assert_eq!(members.each_ref().map(|dir| head(dir)), pins, "{said}");
}

#[test]
fn a_member_without_a_pin_gets_its_checkout_in_a_workweave() {
    for role in ["owned", "dependency"] {
        let mut weave = Weave::new();
        let clone = weave.lib();
        let tip = git_in(&clone, &["rev-parse", "origin/main"]);
        weave.done(&["workweave", "create", "w"]);
        weave.goes_into("w");
        if role == "dependency" {
            weave.has_lib_with("role = \"owned\"", "role = \"dependency\"");
        }
        weave.drops_the_pin_of_lib();
        weave.loses_lib(&clone);
        git_in(&clone, &["branch", "-q", "-D", OWN_BRANCH]);

        let said = weave.done(&["update"]);

        let on = if role == "owned" { OWN_BRANCH } else { "" };
        assert_eq!(weave.on(), [OWN_BRANCH, OWN_BRANCH, on], "{said}");
        assert_eq!(head(&weave.lib()), tip, "{said}");
        assert!(said.contains("pin"), "{said}");
    }
}

#[test]
fn a_missing_checkout_of_a_workweave_on_a_branch_of_its_own_comes_straight_onto_that() {
    let weave = Weave::in_a_workweave_without_lib(&["--branch", "feat"]);
    let clone = weave.clone_of_lib();

    let said = weave.done(&["update"]);

    weave.is_on("feat", &said);
    let own = git_in(&clone, &["branch", "--list", OWN_BRANCH]);
    assert_eq!(own, "", "{said}");
}

#[test]
fn a_missing_checkout_whose_branch_is_behind_the_pin_comes_forward_to_it() {
    let weave = Weave::in_a_workweave_without_lib(&[]);
    let clone = weave.clone_of_lib();
    write(&clone, "new.txt", "brought\n");
    git_in(&clone, &["add", "-A"]);
    git_in(&clone, &["commit", "-qm", "a new file"]);
    let (was, pin) = (git_in(&clone, &["rev-parse", "HEAD~1"]), head(&clone));
    let lock = weave.project().join("rwv.lock");
    let text = std::fs::read_to_string(&lock).unwrap();
    let (before, of_lib) = text.split_once(LIB).unwrap();
    // raw lock bytes: one pin of a lock that rwv wrote is another, and all else stays.
    std::fs::write(
        &lock,
        format!("{before}{LIB}{}", of_lib.replacen(&was, &pin, 1)),
    )
    .unwrap();

    let said = weave.done(&["update"]);

    weave.is_on(OWN_BRANCH, &said);
    assert_eq!(head(&weave.lib()), pin, "{said}");
}

#[test]
fn a_missing_checkout_of_a_dependency_stays_off_the_branch_that_the_primary_is_on() {
    let mut weave = Weave::new();
    weave.has_lib_with("role = \"owned\"", "role = \"dependency\"");
    weave.done(&["workweave", "create", "w"]);
    let clone = weave.lib();
    weave.goes_into("w");
    weave.loses_lib(&clone);

    let said = weave.done(&["update"]);

    assert_eq!(weave.on(), [OWN_BRANCH, OWN_BRANCH, ""], "{said}");
    assert_eq!(head(&weave.lib()), head(&clone), "{said}");
    assert_eq!(git_in(&clone, &["branch", "--show-current"]), "main");
}

#[test]
fn the_only_project_is_activated_also_where_the_command_names_it() {
    for args in [&["update"][..], &["update", "--project", PROJECT]] {
        let weave = Weave::new();
        std::fs::remove_file(weave.at.join(".rwv-active")).unwrap();
        std::fs::remove_dir_all(weave.lib()).unwrap();

        let said = weave.done(args);

        assert!(weave.lib().join("README").exists(), "{said}");
        let active = std::fs::read_to_string(weave.at.join(".rwv-active"));
        assert_eq!(active.unwrap().trim(), PROJECT, "{said}");
    }
}

impl Weave {
    /// A checkout that a person made with git alone, on the branch that the second member
    /// is on.
    pub(super) fn with_a_raw_worktree_on_libs_branch(&self) -> PathBuf {
        let stray = self.at.with_file_name("stray");
        let [.., on] = self.on();
        let adds = ["worktree", "add", "-q", "--force"];
        git_in(
            self.lib(),
            &[&adds[..], &[stray.to_str().unwrap(), &on]].concat(),
        );
        stray
    }
}

#[test]
fn a_member_whose_branch_a_raw_worktree_is_on_too_goes_to_its_pin_and_the_landing_goes_through() {
    let mut weave = Weave::new();
    weave.done(&["workweave", "create", "w"]);
    let primary = weave.at.clone();
    weave.goes_into("w");
    let stray = weave.with_a_raw_worktree_on_libs_branch();
    let pin = head(&weave.lib());

    for _ in 0..2 {
        let said = weave.done(&["update"]);

        assert_eq!(weave.on(), [OWN_BRANCH, OWN_BRANCH, ""], "{said}");
        assert_eq!(head(&weave.lib()), pin, "{said}");
        let why = format!("stays at its pin on no branch, as {OWN_BRANCH} is checked out in");
        assert!(said.contains(&why), "{said}");
        let on = git_in(&stray, &["branch", "--show-current"]);
        assert_eq!(on, OWN_BRANCH, "{said}");
    }

    let said = weave.ends_in_3(&["land", "--retire"]);

    let left = format!("left: {LIB} {OWN_BRANCH}: checked-out");
    assert!(said.contains(&left), "{said}");
    assert!(!weave.at.exists(), "{said}");
    let tip = git_in(primary.join(LIB), &["rev-parse", OWN_BRANCH]);
    assert_eq!(tip, pin, "{said}");
}

#[test]
fn a_member_of_the_primary_whose_branch_a_raw_worktree_is_on_too_goes_to_its_pin() {
    let weave = Weave::new();
    let stray = weave.with_a_raw_worktree_on_libs_branch();
    let pin = head(&weave.lib());

    let said = weave.done(&["update"]);

    assert_eq!(weave.on(), ["main", "main", ""], "{said}");
    assert_eq!(head(&weave.lib()), pin, "{said}");
    assert_eq!(git_in(&stray, &["branch", "--show-current"]), "main");
}

#[test]
fn a_member_on_the_branch_that_another_workweave_has_it_on_goes_to_its_own() {
    let mut weave = Weave::new();
    for name in ["one", "two"] {
        weave.done(&["workweave", "create", name]);
    }
    let primary = weave.at.clone();
    weave.goes_into("two");
    git_in(
        weave.lib(),
        &["switch", "-q", "--ignore-other-worktrees", "p--one"],
    );

    let said = weave.done(&["update"]);

    assert_eq!(weave.on(), ["p--two"; 3], "{said}");
    weave.at = primary;
    weave.goes_into("one");
    assert_eq!(weave.on(), ["p--one"; 3], "{said}");
}

/// An update would leave it where it is, and so nobody is sent to one.
#[test]
fn a_landing_names_what_keeps_a_member_from_its_branch_and_not_an_update_that_moves_nothing() {
    for is_in_the_way in [true, false] {
        let mut weave = Weave::new();
        weave.done(&["workweave", "create", "w"]);
        weave.goes_into("w");
        let lib = weave.lib();
        write(&lib, "new.txt", "brought\n");
        git_in(&lib, &["add", "-A"]);
        git_in(&lib, &["commit", "-qm", "a new file"]);
        weave.done(&["lock", "--commit"]);
        git_in(&lib, &["switch", "-q", "--detach", "HEAD~1"]);
        let named = match is_in_the_way {
            true => {
                write(&lib, "new.txt", "mine\n");
                "new.txt"
            }
            false => {
                git_in(&lib, &["branch", "-q", "-u", "origin/main", OWN_BRANCH]);
                "--unset-upstream"
            }
        };

        let out = weave.run(&["land"]);

        let said = describe(&out);
        assert_eq!(out.status.code(), Some(1), "{said}");
        assert!(said.contains(named), "{said}");
        assert!(!said.contains("rwv update"), "{said}");

        match is_in_the_way {
            true => std::fs::remove_file(lib.join("new.txt")).unwrap(),
            false => drop(git_in(&lib, &["branch", "--unset-upstream", OWN_BRANCH])),
        }
        let said = describe(&weave.run(&["land"]));
        assert!(said.contains("rwv update"), "{said}");
        weave.done(&["update"]);
        weave.done(&["land"]);
    }
}
