//! `rwv member set-branch`, `rwv branch set-mode`, and `rwv lock` over a branch
//! changed by hand are whole or not there: the files, the pin, the record and the
//! members' checkouts go together, and what is a person's stays.

use std::path::PathBuf;

use crate::common;
use common::{cli::describe, git_in};

const PROJECT: &str = "p";
const APP: &str = "github/o/app";
const LIB: &str = "github/o/lib";
const ON_DEV: [&str; 4] = ["member", "set-branch", LIB, "dev"];
const DECLARED: [&str; 4] = ["branch", "set-mode", "feat", "declared"];

struct Weave {
    _of: common::PushWorkspace,
    at: PathBuf,
}

/// All that such a verb writes.
#[derive(Debug, PartialEq, Eq)]
struct Stands {
    files: [String; 2],
    status: String,
    project: String,
    refs: [String; 3],
    on: [String; 3],
}

impl Weave {
    fn new() -> Self {
        let of = common::build_workspace(PROJECT, &[(APP, "owned"), (LIB, "owned")]);
        let at = of.workspace.clone();
        Self { _of: of, at }
    }

    /// The library has a branch `dev`, a commit beyond `main`, and is on `main`.
    fn with_dev() -> Self {
        let weave = Self::new();
        let lib = weave.at.join(LIB);
        git_in(&lib, &["switch", "-qc", "dev"]);
        weave.commits_in_lib("of-dev.txt");
        git_in(&lib, &["switch", "-q", "main"]);
        weave
    }

    /// The project and both members are on the feature `feat`.
    fn on_feat() -> Self {
        let weave = Self::new();
        weave.done(&["branch", "create", "feat"]);
        assert_eq!(weave.on(), ["feat"; 3].map(str::to_owned));
        weave
    }

    fn commits_in_lib(&self, file: &str) -> String {
        let lib = self.at.join(LIB);
        std::fs::write(lib.join(file), "of the library\n").unwrap();
        git_in(&lib, &["add", file]);
        git_in(&lib, &["commit", "-qm", file]);
        git_in(&lib, &["rev-parse", "HEAD"])
    }

    fn project(&self) -> PathBuf {
        self.at.join("projects").join(PROJECT)
    }

    fn dirs(&self) -> [PathBuf; 3] {
        [self.project(), self.at.join(APP), self.at.join(LIB)]
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        let mut rwv = common::rwv();
        rwv.args(args).current_dir(&self.at).output().unwrap()
    }

    #[track_caller]
    fn ends(&self, args: &[&str], with: i32) -> String {
        let out = self.run(args);
        let said = describe(&out);
        assert_eq!(out.status.code(), Some(with), "rwv {args:?}: {said}");
        said
    }

    #[track_caller]
    fn done(&self, args: &[&str]) -> String {
        self.ends(args, 0)
    }

    fn on(&self) -> [String; 3] {
        self.dirs()
            .map(|dir| git_in(dir, &["branch", "--show-current"]))
    }

    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.project().join(name)).unwrap()
    }

    fn committed(&self, name: &str) -> String {
        git_in(self.project(), &["show", &format!("HEAD:{name}")])
    }

    fn pin_in(lock: &str, repo: &str) -> String {
        let lock: serde_json::Value = serde_json::from_str(lock).unwrap();
        let pin = &lock["repositories"][repo]["version"];
        pin.as_str().unwrap().to_owned()
    }

    fn tip(&self, of: &str) -> String {
        git_in(self.at.join(LIB), &["rev-parse", of])
    }

    fn record(&self, branch: &str) -> String {
        let at = format!("rwv-records:{}", common::records::path(branch));
        git_in(self.project(), &["show", &at])
    }

    fn stands(&self) -> Stands {
        let refs = ["for-each-ref", "--format=%(refname) %(objectname)"];
        Stands {
            files: ["rwv.toml", "rwv.lock"].map(|name| self.file(name)),
            status: git_in(self.project(), &["status", "--porcelain"]),
            project: git_in(self.project(), &["rev-parse", "HEAD"]),
            refs: self.dirs().map(|dir| git_in(dir, &refs)),
            on: self.on(),
        }
    }

    fn no_commit_is_let_through(&self) -> PathBuf {
        let hook = self.project().join(".git/hooks/pre-commit");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        common::write_executable(&hook, "#!/bin/sh\necho not today >&2\nexit 1\n");
        hook
    }

    fn has_lib_on_by_hand(&self, branch: &str) {
        let text = self.file("rwv.toml");
        let (before, of_lib) = text.split_once(LIB).unwrap();
        let on = format!("branch = \"{branch}\"");
        let of_lib = of_lib.replacen("branch = \"main\"", &on, 1);
        let text = format!("{before}{LIB}{of_lib}");
        std::fs::write(self.project().join("rwv.toml"), text).unwrap();
    }

    /// rwv dies once git has moved a branch of the repository at `dir`.
    #[cfg(unix)]
    fn killed_once_a_branch_moved_in(&self, dir: &str, args: &[&str]) {
        use std::os::unix::process::ExitStatusExt;
        let gits_parent = "\"$(ps -o ppid= -p $PPID | tr -d ' ')\"";
        let kills = common::ends_its_own::ends_its_own(gits_parent, "rwv");
        let hooks = self.at.join(dir).join(".git").join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let does = format!(
            "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\ngrep -q refs/heads/ || exit 0\n\
             rm -f \"$0\"\n{kills}\n"
        );
        common::write_executable(&hooks.join("reference-transaction"), does);
        let out = self.run(args);
        assert_eq!(out.status.signal(), Some(9), "{}", describe(&out));
    }
}

#[test]
fn a_branch_that_the_commit_hook_says_no_to_changes_nothing() {
    let new = ["member", "set-branch", LIB, "topic", "--new"];
    for args in [&ON_DEV[..], &new] {
        let weave = Weave::with_dev();
        let hook = weave.no_commit_is_let_through();
        let before = weave.stands();

        let said = weave.ends(args, 1);

        assert!(said.contains("not today"), "{said}");
        assert_eq!(weave.stands(), before, "{said}");
        std::fs::remove_file(hook).unwrap();
        let said = weave.done(args);
        assert_eq!(weave.on()[2], args[3], "{said}");
        let status = git_in(weave.project(), &["status", "--porcelain"]);
        assert_eq!(status, "", "{said}");
    }
}

#[test]
fn a_create_whose_hook_says_no_to_the_member_branches_leaves_none_of_them() {
    let weave = Weave::with_dev();
    let hook = weave.no_commit_is_let_through();
    let set = [format!("{LIB}=topic"), format!("{APP}=other")];
    let args = [
        "branch",
        "create",
        "env",
        "--declared",
        "--set-new-branch",
        &set[0],
        "--set-new-branch",
        &set[1],
    ];

    let said = weave.ends(&args, 1);

    assert!(said.contains("not today"), "{said}");
    assert_eq!(weave.on(), ["env", "main", "main"], "{said}");
    let status = git_in(weave.project(), &["status", "--porcelain", "-uno"]);
    assert_eq!(status, "", "{said}");
    let made = git_in(weave.at.join(LIB), &["branch", "--list", "topic"]);
    assert_eq!(made, "", "{said}");
    std::fs::remove_file(hook).unwrap();
    weave.done(&["member", "set-branch", LIB, "topic", "--new"]);
}

#[cfg(unix)]
#[test]
fn a_set_branch_killed_midway_is_whole_or_not_there_with_the_next_command() {
    let new = ["member", "set-branch", LIB, "topic", "--new"];
    for killed_in in [format!("projects/{PROJECT}"), LIB.to_owned()] {
        let weave = Weave::with_dev();
        weave.killed_once_a_branch_moved_in(&killed_in, &new);

        let said = weave.done(&["status"]) + &weave.done(&["lock"]);

        assert!(said.contains("was cut short and"), "{killed_in}: {said}");
        let is_on_topic = weave.on()[2] == "topic";
        let lib = git_in(weave.at.join(LIB), &["branch", "--list", "topic"]);
        assert_eq!(!lib.is_empty(), is_on_topic, "{said}");
        for text in [weave.file("rwv.toml"), weave.committed("rwv.toml")] {
            let declares = text.contains("branch = \"topic\"");
            assert_eq!(declares, is_on_topic, "{said}");
        }
        assert_eq!(
            git_in(weave.project(), &["status", "--porcelain"]),
            "",
            "{said}"
        );
    }
}

#[test]
fn a_feature_member_gets_the_branch_it_declares_and_stays_on_the_features() {
    let weave = Weave::on_feat();
    let pin = Weave::pin_in(&weave.file("rwv.lock"), LIB);

    let said = weave.done(&["member", "set-branch", LIB, "topic", "--new"]);

    assert_eq!(weave.on(), ["feat"; 3].map(str::to_owned), "{said}");
    assert_eq!(weave.tip("topic"), pin, "{said}");
    assert!(weave.committed("rwv.toml").contains("branch = \"topic\""));
    assert_eq!(Weave::pin_in(&weave.committed("rwv.lock"), LIB), pin);
}

#[test]
fn a_lock_takes_a_branch_changed_by_hand_up_with_the_member_and_its_pin() {
    for commits in [false, true] {
        let weave = Weave::with_dev();
        weave.has_lib_on_by_hand("dev");
        let before = weave.stands();
        let args: &[&str] = match commits {
            true => &["lock", "--commit"],
            false => &["lock"],
        };
        if commits {
            let hook = weave.no_commit_is_let_through();
            let said = weave.ends(args, 1);
            assert_eq!(weave.stands(), before, "{said}");
            std::fs::remove_file(hook).unwrap();
        }

        let said = weave.done(args);

        assert_eq!(weave.on(), ["main", "main", "dev"], "{said}");
        let dev = weave.tip("dev");
        assert_eq!(Weave::pin_in(&weave.file("rwv.lock"), LIB), dev, "{said}");
        let committed = weave.committed("rwv.lock");
        assert_eq!(Weave::pin_in(&committed, LIB) == dev, commits, "{said}");
        let moved = git_in(weave.project(), &["rev-parse", "HEAD"]) != before.project;
        assert_eq!(moved, commits, "{said}");
    }
}

#[test]
fn a_pin_set_by_name_is_not_moved_by_a_branch_changed_by_hand_and_its_line_moves_both() {
    let weave = Weave::with_dev();
    weave.commits_in_lib("beyond.txt");
    weave.commits_in_lib("further.txt");
    weave.done(&["lock", "--commit"]);
    let named = weave.tip("main~1");
    weave.done(&["member", "pin", LIB, &named, "--commit"]);
    weave.has_lib_on_by_hand("dev");
    let before = weave.stands();

    let said = weave.ends(&["lock", "--commit"], 1);

    assert_eq!(weave.stands(), before, "{said}");
    let line = said
        .lines()
        .find(|line| line.contains("rwv ") && line.contains("set-branch"));
    let line = line.unwrap_or_else(|| panic!("{said}")).trim();
    let words: Vec<&str> = line.split(' ').skip(1).collect();
    let said = weave.done(&words);
    assert_eq!(weave.on()[2], "dev", "{said}");
    let committed = weave.committed("rwv.lock");
    assert_eq!(Weave::pin_in(&committed, LIB), weave.tip("dev"), "{said}");
    assert!(weave.committed("rwv.toml").contains("branch = \"dev\""));
    assert_eq!(
        git_in(weave.project(), &["status", "--porcelain"]),
        "",
        "{said}"
    );
}

#[test]
fn a_pin_set_by_name_that_the_branch_has_stays_there_and_the_member_goes() {
    let weave = Weave::with_dev();
    weave.commits_in_lib("beyond.txt");
    weave.done(&["lock", "--commit"]);
    let named = weave.tip("main~1");
    weave.done(&["member", "pin", LIB, &named, "--commit"]);
    weave.has_lib_on_by_hand("dev");

    let said = weave.ends(&["lock", "--commit"], 3);

    assert!(said.contains("was set by name"), "{said}");
    assert_eq!(weave.on()[2], "dev", "{said}");
    assert_eq!(Weave::pin_in(&weave.committed("rwv.lock"), LIB), named);
    assert!(weave.committed("rwv.toml").contains("branch = \"dev\""));
}

#[cfg(unix)]
#[test]
fn a_set_mode_killed_midway_has_the_record_and_every_member_or_neither() {
    let mut halfway = 0;
    for killed_in in [
        format!("projects/{PROJECT}"),
        APP.to_owned(),
        LIB.to_owned(),
    ] {
        let weave = Weave::on_feat();
        let was = weave.record("feat");
        for dir in [APP, LIB] {
            git_in(weave.at.join(dir), &["branch", "-q", "-D", "main"]);
        }
        weave.killed_once_a_branch_moved_in(&killed_in, &DECLARED);
        let [_, app, lib] = weave.on();
        halfway += usize::from((weave.record("feat") != was) != (app == "main" && lib == "main"));

        let said = weave.done(&["status"]) + &weave.done(&["lock"]);

        assert!(said.contains("was cut short and"), "{killed_in}: {said}");
        let is_there = weave.record("feat") != was;
        let on = if is_there { "main" } else { "feat" };
        assert_eq!(weave.on(), ["feat", on, on].map(str::to_owned), "{said}");
    }
    assert!(halfway > 0);
}

#[test]
fn a_member_that_cannot_move_stays_named_with_3_and_the_line_brings_it_along() {
    let weave = Weave::on_feat();
    let lib = weave.at.join(LIB);
    git_in(&lib, &["switch", "-q", "main"]);
    std::fs::write(lib.join("README"), "of main\n").unwrap();
    git_in(&lib, &["add", "README"]);
    git_in(&lib, &["commit", "-qm", "of main"]);
    git_in(&lib, &["switch", "-q", "feat"]);
    let was = std::fs::read(lib.join("README")).unwrap();
    std::fs::write(lib.join("README"), "a person's\n").unwrap();

    let said = weave.ends(&DECLARED, 3);

    assert_eq!(weave.on(), ["feat", "main", "feat"], "{said}");
    assert!(said.contains(&format!("{LIB}: edits")), "{said}");
    assert!(!weave.record("feat").contains("main"), "{said}");
    assert!(said.contains("\n    rwv update"), "{said}");

    let said = weave.done(&DECLARED);
    assert!(said.contains("nothing to change"), "{said}");
    assert_eq!(weave.on()[2], "feat", "{said}");
    std::fs::write(lib.join("README"), was).unwrap();
    let said = weave.done(&["update"]);
    assert_eq!(weave.on(), ["feat", "main", "main"], "{said}");
}

#[test]
fn the_record_of_a_branch_that_is_not_checked_out_moves_no_member() {
    let weave = Weave::on_feat();
    weave.done(&["branch", "create", "other"]);
    weave.done(&["switch", "feat"]);

    let said = weave.done(&["branch", "set-mode", "other", "declared"]);

    assert_eq!(weave.on(), ["feat"; 3].map(str::to_owned), "{said}");
    assert!(!weave.record("other").contains("feat"), "{said}");
}

#[test]
fn a_member_without_a_checkout_is_made_where_the_new_record_has_it() {
    let weave = Weave::on_feat();
    std::fs::remove_dir_all(weave.at.join(LIB)).unwrap();

    let said = weave.done(&DECLARED);

    assert_eq!(weave.on(), ["feat", "main", "main"], "{said}");
}
