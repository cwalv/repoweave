//! A clone that a command brings to a folder of its own before it stands in its place:
//! its `post-checkout` hook, and what of that folder is left.

use crate::common;
use crate::common::cli;
use std::path::{Path, PathBuf};
use std::process::Command;

const LIB: &str = "local/acme/lib";

/// A weave in which a command is about to bring clones.
struct Ready {
    tmp: tempfile::TempDir,
    ws: PathBuf,
    args: Vec<String>,
    /// Where they are to stand, in the order they come.
    places: Vec<&'static str>,
}

impl Ready {
    /// The project `demo` with the member `LIB`, published, and an empty folder.
    fn published() -> (tempfile::TempDir, PathBuf, [String; 2]) {
        let tmp = common::tempdir().unwrap();
        let lib = super::member_place_test::origin(tmp.path(), "acme/lib");
        let made = tmp.path().join("made");
        std::fs::create_dir_all(&made).unwrap();
        cli::succeed(&["init", "demo", "--history", "linear"], &made);
        cli::succeed(&["member", "add", &lib], &made);
        let (of, to) = ("made/projects/demo", "origins/acme/demo.git");
        common::git_in(tmp.path(), &["clone", "-q", "--bare", of, to]);
        let demo = common::file_url(common::under(tmp.path(), to));
        let ws = tmp.path().join("a weave");
        std::fs::create_dir(&ws).unwrap();
        (tmp, ws, [demo, lib])
    }

    fn clone() -> Self {
        let (tmp, ws, [demo, _]) = Self::published();
        Self {
            tmp,
            ws,
            args: vec!["clone".to_owned(), demo],
            places: vec!["projects/demo", LIB],
        }
    }

    fn update() -> Self {
        let Self { tmp, ws, args, .. } = Self::clone();
        cli::succeed(&["clone", &args[1]], &ws);
        std::fs::remove_dir_all(common::under(&ws, LIB)).unwrap();
        Self {
            tmp,
            ws,
            args: vec!["update".to_owned()],
            places: vec![LIB],
        }
    }

    fn member_add() -> Self {
        let (tmp, ws, [_, lib]) = Self::published();
        cli::succeed(&["init", "demo", "--history", "linear"], &ws);
        Self {
            tmp,
            ws,
            args: ["member", "add", &lib].map(str::to_owned).to_vec(),
            places: vec![LIB],
        }
    }

    fn command(&self) -> Command {
        let mut cmd = common::rwv_std();
        cmd.args(&self.args).current_dir(&self.ws);
        cmd
    }
}

/// A `post-checkout` hook for every repository, which notes where it runs and with what.
#[cfg(unix)]
struct Hook {
    dir: PathBuf,
    ran: PathBuf,
}

#[cfg(unix)]
impl Hook {
    fn that(tmp: &Path, then: &str) -> Self {
        let (dir, ran) = (tmp.join("hooks"), tmp.join("ran"));
        std::fs::create_dir_all(&dir).unwrap();
        let note = format!("echo \"$(pwd -P)|$*\" >> '{}'", ran.display());
        let hook = dir.join("post-checkout");
        common::write_executable(&hook, format!("#!/bin/sh\n{note}\n{then}\n"));
        Self { dir, ran }
    }

    fn settings(&self) -> Vec<(String, String)> {
        common::git_config_env(&[("core.hooksPath", self.dir.to_str().unwrap())])
    }

    /// Where it ran below `root` and its arguments, since the last time this was asked.
    fn ran(&self, root: &Path) -> Vec<(String, String)> {
        let ran = std::fs::read_to_string(&self.ran).unwrap_or_default();
        let _ = std::fs::remove_file(&self.ran);
        let root = root.canonicalize().unwrap();
        let lines = ran.lines().map(|line| line.split_once('|').unwrap());
        let below = |at: &str| match Path::new(at).strip_prefix(&root) {
            Ok(below) => below.display().to_string(),
            Err(_) => at.to_owned(),
        };
        lines
            .map(|(at, args)| (below(at), args.to_owned()))
            .collect()
    }

    /// What `git clone` of the clone at `place` gives it.
    fn args_by_git(&self, tmp: &Path, place: &Path) -> String {
        let to = tmp.join("by git");
        let (from, to_arg) = (place.to_str().unwrap(), to.to_str().unwrap());
        let mut cmd = common::git();
        cmd.args(["clone", "-q", from, to_arg]).current_dir(tmp);
        cmd.envs(self.settings()).output().unwrap();
        std::fs::remove_dir_all(&to).unwrap();
        let [(_, args)] = <[_; 1]>::try_from(self.ran(tmp)).unwrap();
        args
    }
}

/// It runs once for each clone, in its place, as at the end of `git clone`; where it says
/// no, that is named with the line that runs it again, and all else is done.
#[cfg(unix)]
fn runs_its_hook_in_its_place(ready: impl Fn() -> Ready) {
    let bring = |then: &str| {
        let ready = ready();
        let hook = Hook::that(ready.tmp.path(), then);
        let out = ready.command().envs(hook.settings()).output().unwrap();
        let ran = hook.ran(&ready.ws);
        let expected = ready.places.iter().map(|place| {
            let at = common::under(&ready.ws, place);
            (place.to_string(), hook.args_by_git(ready.tmp.path(), &at))
        });
        assert_eq!(ran, expected.collect::<Vec<_>>(), "{}", cli::describe(&out));
        (ready, hook, out, ran)
    };

    let (_, _, out, _) = bring("exit 0");
    assert!(out.status.success(), "{}", cli::describe(&out));

    let (ready, hook, out, ran) = bring("exit 7");
    assert_eq!(out.status.code(), Some(3), "{}", cli::describe(&out));
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    for place in &ready.places {
        let at = common::under(&ready.ws, place);
        let named = format!("run the post-checkout hook in {}: ", at.display());
        assert!(said.contains(&named), "{said}");
        assert_eq!(common::git_in(&at, &["status", "--porcelain"]), "");
    }
    Hook::that(ready.tmp.path(), "exit 0");
    let lines = said.lines().filter(|line| line.starts_with("    git -C "));
    for line in lines {
        let mut sh = common::cleared_env::command("sh");
        let typed = sh.args(["-c", line]).envs(hook.settings()).status();
        assert!(typed.unwrap().success(), "{line}");
    }
    assert_eq!(hook.ran(&ready.ws), ran);
    let after = cli::succeed(&["update"], &ready.ws);
    assert!(!cli::describe(&after).contains("post-checkout"));
    assert_eq!(hook.ran(&ready.ws), []);
}

#[cfg(unix)]
#[test]
fn a_project_that_is_cloned_and_its_member_run_their_hook_in_their_places() {
    runs_its_hook_in_its_place(Ready::clone);
}

#[cfg(unix)]
#[test]
fn a_member_that_is_added_runs_its_hook_in_its_place() {
    runs_its_hook_in_its_place(Ready::member_add);
}

#[cfg(unix)]
#[test]
fn a_member_that_an_update_clones_runs_its_hook_in_its_place() {
    runs_its_hook_in_its_place(Ready::update);
}
