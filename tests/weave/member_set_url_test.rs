//! `rwv member set-url`: the entry, the lock's url and what the member's branch takes
//! in from go together or stay, a place spelled otherwise is written, and a password in
//! a url is in nothing but the files that are to have it.

use std::path::{Path, PathBuf};

use crate::common;
use common::{cli::describe, git_in};

const PROJECT: &str = "p";
const LIB: &str = "github/o/lib";
const SSH: &str = "git@github.com:acme/lib.git";
const HTTPS: &str = "https://github.com/acme/lib.git";
const SECRET: &str = "https://me:made-up-secret@example.invalid/acme/lib.git";
const SHOWN: &str = "https://***@example.invalid/acme/lib.git";

struct Weave {
    of: common::PushWorkspace,
}

impl Weave {
    fn new() -> Self {
        let of = common::build_workspace(PROJECT, &[(LIB, "owned")]);
        Self { of }
    }

    fn lib(&self) -> PathBuf {
        self.of.workspace.join(LIB)
    }

    fn project(&self) -> PathBuf {
        self.of.workspace.join("projects").join(PROJECT)
    }

    /// A copy of the library that its clone has fetched as the remote `mirror`.
    fn mirror(&self) -> String {
        let at = self.of._tmp.path().join("mirror.git");
        let clone = ["clone", "-q", "--bare", ".", at.to_str().unwrap()];
        git_in(self.lib(), &clone);
        let url = common::file_url(&at);
        git_in(self.lib(), &["remote", "add", "mirror", &url]);
        git_in(self.lib(), &["fetch", "-q", "mirror"]);
        url
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        let mut rwv = common::rwv();
        let rwv = rwv.args(args).current_dir(&self.of.workspace);
        rwv.output().unwrap()
    }

    #[track_caller]
    fn done(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "rwv {args:?}: {}", describe(&out));
        describe(&out)
    }

    fn set(&self, url: &str) -> String {
        self.done(&["member", "set-url", LIB, url])
    }

    /// Whether the file and the commit, of the manifest and of the lock, have `url`.
    fn have(&self, url: &str) -> [bool; 4] {
        let on_disk = |name| std::fs::read_to_string(self.project().join(name)).unwrap();
        let committed = |name| git_in(self.project(), &["show", &format!("HEAD:{name}")]);
        let [toml, lock] = ["rwv.toml", "rwv.lock"];
        [
            on_disk(toml),
            committed(toml),
            on_disk(lock),
            committed(lock),
        ]
        .map(|text| text.contains(&format!("\"{url}\"")))
    }

    fn takes_in_from(&self) -> String {
        git_in(self.lib(), &["config", "branch.main.remote"])
    }

    fn status(&self) -> String {
        git_in(self.project(), &["status", "--porcelain"])
    }

    fn hook(&self, name: &str, does: &str) {
        let hooks = self.project().join(".git").join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        common::write_executable(&hooks.join(name), does);
    }

    /// rwv dies once git has moved a branch of the project.
    #[cfg(unix)]
    fn killed(&self, args: &[&str]) {
        use std::os::unix::process::ExitStatusExt;
        let gits_parent = "\"$(ps -o ppid= -p $PPID | tr -d ' ')\"";
        let kills = common::ends_its_own::ends_its_own(gits_parent, "rwv");
        let does = format!(
            "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\ngrep -q refs/heads/ || exit 0\n\
             rm -f \"$0\"\n{kills}\n"
        );
        self.hook("reference-transaction", &does);
        let out = self.run(args);
        assert_eq!(out.status.signal(), Some(9), "{}", describe(&out));
    }
}

/// The one line for a person to type that changes the remote.
#[track_caller]
fn git_line(said: &str) -> String {
    let mut lines = said.lines().map(str::trim);
    let line = lines.find(|line| line.starts_with("git -C"));
    line.unwrap_or_else(|| panic!("no git line: {said}"))
        .to_owned()
}

#[test]
fn a_url_that_the_commit_hook_says_no_to_changes_nothing() {
    let weave = Weave::new();
    let url = weave.mirror();
    weave.hook("pre-commit", "#!/bin/sh\necho not today >&2\nexit 1\n");

    let out = weave.run(&["member", "set-url", LIB, &url]);

    let said = describe(&out);
    assert!(
        !out.status.success() && said.contains("not today"),
        "{said}"
    );
    assert_eq!(weave.have(&url), [false; 4], "{said}");
    assert_eq!(weave.takes_in_from(), "origin", "{said}");
    assert_eq!(weave.status(), "", "{said}");
}

#[cfg(unix)]
#[test]
fn a_url_killed_midway_is_whole_or_not_there_with_the_next_command() {
    let weave = Weave::new();
    let url = weave.mirror();
    weave.killed(&["member", "set-url", LIB, &url]);

    let said = weave.done(&["lock"]);

    assert!(said.contains("was cut short and"), "{said}");
    let is_set = weave.takes_in_from() == "mirror";
    assert_eq!(weave.have(&url), [is_set; 4], "{said}");
    assert_eq!(weave.status(), "", "{said}");
}

#[test]
fn a_url_typed_by_hand_is_committed_with_its_branch_relinked() {
    let weave = Weave::new();
    let url = weave.mirror();
    let file = weave.project().join("rwv.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    let was = common::file_url(&weave.of.manifest_bares[0].1);
    assert!(text.contains(&was), "{text}");
    std::fs::write(&file, text.replace(&was, &url)).unwrap();

    let said = weave.set(&url);

    assert_eq!(weave.have(&url), [true; 4], "{said}");
    assert_eq!(weave.takes_in_from(), "mirror", "{said}");
    assert_eq!(weave.status(), "", "{said}");
    let again = weave.set(&url);
    assert!(again.contains("nothing to change"), "{again}");
}

#[test]
fn a_place_spelled_otherwise_is_written_and_the_clones_remote_keeps_its_url() {
    let weave = Weave::new();
    git_in(weave.lib(), &["remote", "set-url", "origin", SSH]);
    weave.set(SSH);

    let said = weave.set(HTTPS);

    assert_eq!(weave.have(HTTPS), [true; 4], "{said}");
    assert_eq!(weave.takes_in_from(), "origin", "{said}");
    let url = ["remote", "get-url", "origin"];
    assert_eq!(git_in(weave.lib(), &url), SSH, "{said}");
    let line = git_line(&said);
    assert!(line.contains("remote set-url origin"), "{said}");
    let mut sh = common::cleared_env::command("sh");
    let ran = sh.args(["-c", &line]).status().unwrap();
    assert!(ran.success(), "{line}");
    assert_eq!(git_in(weave.lib(), &url), HTTPS, "{line}");
    let again = weave.set(HTTPS);
    assert!(!again.contains("git -C"), "{again}");
}

#[test]
fn the_projects_remote_keeps_its_url_where_the_place_is_spelled_otherwise() {
    let weave = Weave::new();
    git_in(weave.project(), &["remote", "set-url", "origin", SSH]);

    let said = weave.done(&["member", "set-url", "projects/p", HTTPS]);

    let url = ["remote", "get-url", "origin"];
    assert_eq!(git_in(weave.project(), &url), SSH, "{said}");
    assert_eq!(
        git_in(weave.project(), &["config", "rwv.url-remote"]),
        "origin"
    );
    assert!(said.contains(SSH), "{said}");
    let line = git_line(&said);
    assert!(line.contains(HTTPS), "{said}");
}

/// Each object of the store of `repo` that has the password, as its kind and text.
fn with_the_password(repo: &Path) -> Vec<(String, String)> {
    let format = "--batch-check=%(objecttype) %(objectname)";
    let all = git_in(repo, &["cat-file", "--batch-all-objects", format]);
    let all = all.lines().map(|line| line.split_once(' ').unwrap());
    let read = all.map(|(kind, id)| {
        let mut git = common::git();
        let git = git.args(["cat-file", kind, id]).current_dir(repo);
        let out = git.output().unwrap().stdout;
        (kind.to_owned(), String::from_utf8_lossy(&out).into_owned())
    });
    read.filter(|(_, text)| text.contains("made-up-secret"))
        .collect()
}

#[test]
fn a_password_in_a_members_url_is_in_the_two_files_alone() {
    let weave = Weave::new();
    weave.done(&["update"]);
    let url = common::file_url(&weave.of.manifest_bares[0].1);

    let said = weave.set(SECRET) + &weave.done(&["update"]);

    assert_eq!(weave.have(SECRET), [true; 4]);
    assert!(!said.contains("made-up-secret"), "{said}");
    let changed = format!("member-changed url: {url} -> {SHOWN}");
    assert!(said.contains(&changed), "{said}");
    let message = git_in(weave.project(), &["log", "-1", "--format=%B"]);
    assert!(message.contains(SHOWN), "{message}");
    let on_disk = |name| std::fs::read_to_string(weave.project().join(name)).unwrap();
    let files = ["rwv.toml", "rwv.lock"].map(on_disk);
    let stored = with_the_password(&weave.project());
    assert_eq!(stored.len(), 2, "{stored:?}");
    for (kind, text) in stored {
        assert!(kind == "blob" && files.contains(&text), "{kind}: {text}");
    }
    assert_eq!(with_the_password(&weave.lib()), []);
}

#[test]
fn a_password_is_not_said_where_the_remotes_name_is_taken() {
    let weave = Weave::new();
    let plain = SECRET.replace("me:made-up-secret@", "");
    git_in(weave.lib(), &["remote", "add", "acme", &plain]);

    let taken = weave.run(&["member", "set-url", LIB, SECRET]);
    let taken = common::cli::refused(&taken, repoweave::diagnosis::State::NameTaken);

    assert!(taken.contains(SHOWN), "{taken}");
    assert!(!taken.contains("made-up-secret"), "{taken}");
}

#[test]
fn a_password_in_the_projects_url_is_in_its_remote_alone() {
    let weave = Weave::new();

    let said = weave.done(&["member", "set-url", "projects/p", SECRET]);

    assert!(said.contains(SHOWN), "{said}");
    assert!(!said.contains("made-up-secret"), "{said}");
    let remote = git_in(weave.project(), &["config", "rwv.url-remote"]);
    let url = ["remote", "get-url", &remote];
    assert_eq!(git_in(weave.project(), &url), SECRET);
    assert_eq!(with_the_password(&weave.project()), []);
}

#[cfg(unix)]
#[test]
fn a_password_is_not_said_by_the_command_that_ends_a_killed_one() {
    let set_url = ["member", "set-url", LIB, SECRET];
    let set_branch = ["member", "set-branch", LIB, "dev", "--new", "--url", SECRET];
    for args in [&set_url[..], &set_branch] {
        let weave = Weave::new();
        weave.killed(args);

        let said = weave.done(&["lock"]);

        assert!(said.contains("was cut short and"), "{said}");
        assert!(!said.contains("made-up-secret"), "{args:?}: {said}");
    }
}
