//! `rwv branch create` is whole or not there: the project, every member and the
//! record come onto the new branch together, and what is a person's stays.

use std::path::{Path, PathBuf};

use crate::common;
use common::{cli::describe, git_in};

pub(super) const PROJECT: &str = "p";
pub(super) const APP: &str = "github/o/app";
pub(super) const LIB: &str = "github/o/lib";
const OWN: &str = "what a person keeps out of git\n";

pub(super) struct Weave {
    _of: common::PushWorkspace,
    pub(super) at: PathBuf,
}

impl Weave {
    pub(super) fn new() -> Self {
        let of = common::build_workspace(PROJECT, &[(APP, "owned"), (LIB, "owned")]);
        let at = of.workspace.clone();
        Self { _of: of, at }
    }

    pub(super) fn project(&self) -> PathBuf {
        self.at.join("projects").join(PROJECT)
    }

    pub(super) fn lib(&self) -> PathBuf {
        self.at.join(LIB)
    }

    pub(super) fn run(&self, args: &[&str]) -> std::process::Output {
        let mut rwv = common::rwv();
        rwv.args(args).current_dir(&self.at).output().unwrap()
    }

    #[track_caller]
    pub(super) fn done(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "rwv {args:?}: {}", describe(&out));
        describe(&out)
    }

    /// The branch that each checkout is on.
    pub(super) fn on(&self) -> [String; 3] {
        [self.project(), self.at.join(APP), self.lib()]
            .map(|dir| git_in(dir, &["branch", "--show-current"]))
    }

    /// Whether the branch `feat` is in each store, and its record.
    fn has_feat(&self) -> [bool; 4] {
        let named = |dir: PathBuf| !git_in(dir, &["branch", "--list", "feat"]).is_empty();
        let record = format!("rwv-records:{}", common::records::path("feat"));
        [
            named(self.project()),
            named(self.at.join(APP)),
            named(self.lib()),
            git_out(&self.project(), &["show", &record])
                .status
                .success(),
        ]
    }

    #[track_caller]
    fn made_nothing(&self, said: &str) {
        assert_eq!(self.has_feat(), [false; 4], "{said}");
        assert!(self.on().iter().all(|on| on != "feat"), "{said}");
    }

    /// The second member one commit behind its pin, which brings `new.txt`.
    fn behind() -> Self {
        let weave = Self::new();
        let lib = weave.lib();
        write(&lib, "new.txt", "brought\n");
        git_in(&lib, &["add", "-A"]);
        git_in(&lib, &["commit", "-qm", "a new file"]);
        git_in(&lib, &["push", "-q", "origin", "main"]);
        weave.done(&["lock", "--commit"]);
        git_in(&lib, &["reset", "-q", "--hard", "HEAD~1"]);
        weave
    }

    /// The second member a dependency, and on the project's branch `ahead` its pin is
    /// a commit further, which is answered.
    fn pins_a_dependency_ahead(&self) -> String {
        let (project, lib) = (self.project(), self.lib());
        self.has_lib_with("role = \"owned\"", "role = \"dependency\"");
        let old = git_in(&project, &["rev-parse", "HEAD"]);
        write(&lib, "new.txt", "brought\n");
        git_in(&lib, &["add", "-A"]);
        git_in(&lib, &["commit", "-qm", "a new file"]);
        git_in(&lib, &["push", "-q", "origin", "main"]);
        self.done(&["lock", "--commit"]);
        git_in(&project, &["branch", "-q", "ahead"]);
        git_in(&project, &["reset", "-q", "--hard", &old]);
        let pin = git_in(&lib, &["rev-parse", "HEAD"]);
        git_in(&lib, &["reset", "-q", "--hard", "HEAD~1"]);
        pin
    }

    pub(super) fn goes_into(&mut self, workweave: &str) {
        let container = self.at.with_file_name(".workweaves");
        self.at = container.join(format!("{PROJECT}--{workweave}"));
    }

    pub(super) fn has_lib_with(&self, was: &str, is: &str) {
        let at = self.project().join("rwv.toml");
        let text = std::fs::read_to_string(&at).unwrap();
        let (before, of_lib) = text.split_once(LIB).unwrap();
        let of_lib = of_lib.replacen(was, is, 1);
        std::fs::write(&at, format!("{before}{LIB}{of_lib}")).unwrap();
        git_in(self.project(), &["commit", "-qam", is]);
    }

    /// What comes of `args` where somebody writes their own text into `file` once that
    /// was judged to make room: it is there still, or in a restore point of `dir`.
    #[track_caller]
    pub(super) fn keeps_what_is_saved_once_judged(
        &self,
        (dir, file): (&Path, &str),
        args: &[&str],
    ) -> std::process::Output {
        let mut rwv = common::rwv_std();
        rwv.args(args).current_dir(&self.at);
        let pause = self.at.with_file_name("pause");
        let held = common::pause::Paused::spawn(rwv, "room-judged", &pause)
            .unwrap_or_else(|why| panic!("{why}"));
        write(dir, file, OWN);

        let out = held.release();

        let points = ["for-each-ref", "--format=%(refname)", "refs/rwv/backup"];
        let points = git_in(dir, &points);
        let is_kept = |point: &str| {
            let has = git_out(dir, &["show", &format!("{point}:{file}")]);
            has.status.success() && has.stdout == OWN.as_bytes()
        };
        let stands = std::fs::read(dir.join(file)).unwrap_or_default();
        assert!(
            stands == OWN.as_bytes() || points.lines().any(is_kept),
            "{}",
            describe(&out)
        );
        out
    }

    /// A file of the project whose text is a commit behind the branch checked out, which
    /// was moved without it.
    fn has_a_file_left_behind(&self) -> &'static str {
        let (project, file) = (self.project(), "notes.txt");
        write(&project, file, "old\n");
        git_in(&project, &["add", file]);
        git_in(&project, &["commit", "-qm", "old"]);
        let old = git_in(&project, &["rev-parse", "HEAD"]);
        write(&project, file, "new\n");
        git_in(&project, &["commit", "-qam", "new"]);
        let new = git_in(&project, &["rev-parse", "HEAD"]);
        git_in(&project, &["reset", "-q", "--hard", &old]);
        self.done(&["status"]);
        let branch = git_in(&project, &["symbolic-ref", "HEAD"]);
        git_in(&project, &["update-ref", &branch, &new]);
        file
    }

    /// A branch `tracks`, which has a generated file that stands untracked on `main`,
    /// and the file.
    pub(super) fn with_a_generated_file_tracked_elsewhere(&self) -> String {
        let (project, file) = (self.project(), format!("{PROJECT}.code-workspace"));
        self.done(&["branch", "create", "tracks", "--declared"]);
        self.done(&["doctor", "--fix"]);
        git_in(&project, &["add", "-f", &file]);
        git_in(&project, &["commit", "-qm", "the generated file"]);
        self.done(&["switch", "main"]);
        assert!(project.join(&file).exists());
        file
    }

    /// The branch checked out pins the second member at a commit that no repository
    /// has, which is answered.
    pub(super) fn pins_lib_at_nobodys_commit(&self) -> String {
        let lock = self.project().join("rwv.lock");
        let text = std::fs::read_to_string(&lock).unwrap();
        let pin = git_in(self.lib(), &["rev-parse", "HEAD"]);
        let nobodys = "5".repeat(pin.len());
        let (before, of_lib) = text.split_once(LIB).unwrap();
        let of_lib = of_lib.replacen(&pin, &nobodys, 1);
        // raw lock bytes: one pin of a lock that rwv wrote is another, and all else stays.
        std::fs::write(&lock, format!("{before}{LIB}{of_lib}")).unwrap();
        git_in(self.project(), &["commit", "-qam", "a pin of nobody's"]);
        nobodys
    }

    /// The second member declares `dev`.
    fn with_dev_declared(&self) {
        self.has_lib_with("branch = \"main\"", "branch = \"dev\"");
    }
}

fn git_out(dir: &Path, args: &[&str]) -> std::process::Output {
    common::git().args(args).current_dir(dir).output().unwrap()
}

pub(super) fn write(dir: &Path, file: &str, text: &str) {
    std::fs::write(dir.join(file), text).unwrap();
}

fn ignores_the_new_file(dir: &Path) {
    write(&dir.join(".git").join("info"), "exclude", "new.txt\n");
}

/// Whether `text` is in an object or a file of the store at `dir`.
fn holds(dir: &Path, text: &str) -> bool {
    let has = |bytes: &[u8]| bytes.windows(text.len()).any(|at| at == text.as_bytes());
    let objects = git_out(dir, &["cat-file", "--batch-all-objects", "--batch"]);
    let mut dirs = vec![dir.join(".git")];
    let mut found = has(&objects.stdout);
    while let Some(at) = dirs.pop() {
        for of in std::fs::read_dir(at).unwrap().map(|of| of.unwrap().path()) {
            match of.is_dir() {
                true => dirs.push(of),
                false => found |= has(&std::fs::read(of).unwrap()),
            }
        }
    }
    found
}

#[cfg(unix)]
pub(super) fn killed_once_a_branch_moved_in(weave: &Weave, dir: &Path, args: &[&str]) {
    use std::os::unix::process::ExitStatusExt;
    let gits_parent = "\"$(ps -o ppid= -p $PPID | tr -d ' ')\"";
    let kills = common::ends_its_own::ends_its_own(gits_parent, "rwv");
    let hook = dir.join(".git").join("hooks").join("reference-transaction");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let does = format!(
        "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\ngrep -q refs/heads/ || exit 0\n\
         rm -f \"$0\"\n{kills}\n"
    );
    common::write_executable(&hook, does);
    let out = weave.run(args);
    assert_eq!(out.status.signal(), Some(9), "{}", describe(&out));
}

#[cfg(unix)]
#[test]
fn a_create_killed_midway_is_whole_or_not_there_with_the_next_command() {
    let mut halfway = 0;
    for killed_in in [
        PathBuf::from("projects").join(PROJECT),
        APP.into(),
        LIB.into(),
    ] {
        let weave = Weave::behind();
        write(&weave.lib(), "mine.txt", "mine\n");
        write(&weave.lib().join(".git").join("info"), "exclude", "kept\n");
        write(&weave.lib(), "kept", OWN);

        killed_once_a_branch_moved_in(
            &weave,
            &weave.at.join(&killed_in),
            &["branch", "create", "feat"],
        );

        let stood = weave.has_feat();
        halfway += usize::from(stood.contains(&true) && stood.contains(&false));
        assert!(!holds(&weave.lib(), OWN));
        let said = weave.done(&["status"]);
        let said = said + &weave.done(&["lock"]);
        assert!(said.contains("was cut short and"), "{killed_in:?}: {said}");
        let has = weave.has_feat();
        assert!(has == [true; 4] || has == [false; 4], "{has:?}: {said}");
        let on = if has[0] { "feat" } else { "main" };
        assert_eq!(weave.on(), [on; 3].map(str::to_owned), "{said}");
        let stands = git_in(weave.lib(), &["status", "--porcelain"]);
        assert_eq!(stands, "?? mine.txt", "{said}");
        assert_eq!(common::read_normalized(weave.lib().join("kept")), OWN);
        if !has[0] {
            weave.done(&["branch", "create", "feat"]);
        }
        assert_eq!(weave.has_feat(), [true; 4]);
    }
    assert!(halfway > 0);
}

#[test]
fn a_create_leaves_every_edit_as_it_stands() {
    let weave = Weave::new();
    weave.done(&["doctor", "--fix"]);
    let dirs = [weave.project(), weave.lib()];
    for dir in &dirs {
        write(dir, "staged.txt", "staged\n");
        git_in(dir, &["add", "staged.txt"]);
        write(dir, "staged.txt", "and changed\n");
        write(dir, "new.txt", "new\n");
    }
    write(&weave.lib(), "README", "mine\n");
    let stands = || {
        dirs.each_ref().map(|dir| {
            let edits = git_in(dir, &["diff", "HEAD"]) + &git_in(dir, &["diff", "--cached"]);
            edits + &git_in(dir, &["status", "--porcelain"])
        })
    };
    let before = stands();

    let said = weave.done(&["branch", "create", "feat"]);

    assert_eq!(weave.has_feat(), [true; 4], "{said}");
    assert_eq!(stands(), before, "{said}");
    assert!(!said.contains("restore point"), "{said}");
}

#[test]
fn an_ignored_file_in_a_members_way_refuses_the_whole_create_and_is_put_in_no_store() {
    let weave = Weave::behind();
    let lib = weave.lib();
    ignores_the_new_file(&lib);
    write(&lib, "new.txt", OWN);

    let out = weave.run(&["branch", "create", "feat"]);

    let said = describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("new.txt"), "{said}");
    weave.made_nothing(&said);
    assert_eq!(common::read_normalized(lib.join("new.txt")), OWN);
    assert!(!holds(&lib, OWN) && !holds(&weave.project(), OWN));
}

#[test]
fn a_file_with_the_text_that_a_member_comes_to_is_in_nobodys_way() {
    for ignored in [false, true] {
        let weave = Weave::behind();
        let lib = weave.lib();
        write(&lib, "new.txt", "brought\n");
        if ignored {
            ignores_the_new_file(&lib);
            common::write_as_git_brings(&lib, "origin/main", "new.txt");
        }

        let said = weave.done(&["branch", "create", "feat"]);

        assert_eq!(weave.has_feat(), [true; 4], "{said}");
        assert_eq!(git_in(&lib, &["status", "--porcelain"]), "", "{said}");
        assert_eq!(common::read_normalized(lib.join("new.txt")), "brought\n");
    }
}

#[test]
fn a_file_with_the_text_that_a_set_mode_brings_a_member_to_is_in_nobodys_way() {
    for ignored in [false, true] {
        let weave = Weave::new();
        let lib = weave.lib();
        write(&lib, "new.txt", "brought\n");
        git_in(&lib, &["add", "-A"]);
        git_in(&lib, &["commit", "-qm", "a new file"]);
        weave.done(&["lock", "--commit"]);
        weave.done(&["branch", "create", "feat"]);
        git_in(&lib, &["reset", "-q", "--hard", "HEAD~1"]);
        write(&lib, "new.txt", "brought\n");
        if ignored {
            ignores_the_new_file(&lib);
            common::write_as_git_brings(&lib, "main", "new.txt");
        }

        let said = weave.done(&["branch", "set-mode", "feat", "declared"]);

        assert_eq!(weave.on(), ["feat", "main", "main"], "{said}");
        assert_eq!(git_in(&lib, &["status", "--porcelain"]), "", "{said}");
        assert_eq!(common::read_normalized(lib.join("new.txt")), "brought\n");
    }
}

#[test]
fn a_text_saved_over_a_members_file_that_makes_room_refuses_the_create_and_stays() {
    for ignored in [false, true] {
        let weave = Weave::behind();
        let lib = weave.lib();
        write(&lib, "new.txt", "brought\n");
        if ignored {
            ignores_the_new_file(&lib);
        }

        let args = ["branch", "create", "feat"];
        let out = weave.keeps_what_is_saved_once_judged((&lib, "new.txt"), &args);

        let said = describe(&out);
        assert_eq!(out.status.code(), Some(1), "{said}");
        assert!(said.contains("new.txt"), "{said}");
        weave.made_nothing(&said);
        if ignored {
            assert!(!holds(&lib, OWN) && !holds(&weave.project(), OWN));
        }
    }
}

#[test]
fn a_text_saved_over_a_generated_file_that_makes_room_outlives_a_create() {
    let weave = Weave::new();
    let file = weave.with_a_generated_file_tracked_elsewhere();

    let args = ["branch", "create", "feat", "--at", "tracks"];
    weave.keeps_what_is_saved_once_judged((&weave.project(), &file), &args);
}

#[test]
fn a_text_saved_over_a_file_that_a_moved_branch_left_behind_outlives_a_create() {
    let weave = Weave::new();
    let file = weave.has_a_file_left_behind();

    let args = ["branch", "create", "feat"];
    weave.keeps_what_is_saved_once_judged((&weave.project(), file), &args);
}

#[test]
fn a_text_saved_over_a_file_that_a_moved_branch_left_behind_outlives_a_set_mode() {
    let weave = Weave::new();
    weave.done(&["branch", "create", "feat"]);
    let file = weave.has_a_file_left_behind();

    let args = ["branch", "set-mode", "feat", "declared"];
    weave.keeps_what_is_saved_once_judged((&weave.project(), file), &args);
}

#[test]
fn a_member_on_no_branch_comes_to_the_pin_of_where_the_new_branch_starts() {
    let mut weave = Weave::new();
    let pin = weave.pins_a_dependency_ahead();
    weave.done(&["workweave", "create", "w"]);
    weave.goes_into("w");
    let on = |dir: PathBuf| git_in(dir, &["branch", "--show-current"]);
    assert_eq!(on(weave.lib()), "", "its branch is the primary's");
    assert_ne!(git_in(weave.lib(), &["rev-parse", "HEAD"]), pin);

    let said = weave.done(&["branch", "create", "feat", "--at", "ahead"]);

    assert_eq!(on(weave.lib()), "", "{said}");
    assert_eq!(git_in(weave.lib(), &["rev-parse", "HEAD"]), pin, "{said}");
    assert_eq!(on(weave.project()), "feat", "{said}");
}

#[test]
fn a_member_that_stays_on_its_branch_comes_forward_with_it() {
    let weave = Weave::new();
    let pin = weave.pins_a_dependency_ahead();

    let said = weave.done(&["branch", "create", "feat", "--at", "ahead"]);

    assert_eq!(weave.on(), ["feat", "feat", "main"], "{said}");
    assert!(said.contains(&format!("{LIB}: files ")), "{said}");
    assert_eq!(git_in(weave.lib(), &["rev-parse", "HEAD"]), pin, "{said}");
}

#[test]
fn a_pin_that_nobody_has_refuses_before_anything_is_made() {
    let mut weave = Weave::new();
    weave.done(&["workweave", "create", "w"]);
    weave.goes_into("w");
    let nobodys = weave.pins_lib_at_nobodys_commit();

    let out = weave.run(&["branch", "create", "feat"]);

    let said = describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains(&nobodys[..7]), "{said}");
    weave.made_nothing(&said);
}

#[test]
fn a_pin_the_primarys_clone_lacks_is_named_and_the_create_ends_in_3() {
    let weave = Weave::new();
    let stood = git_in(weave.lib(), &["rev-parse", "HEAD"]);
    weave.pins_lib_at_nobodys_commit();

    let out = weave.run(&["branch", "create", "feat"]);

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(3), "{said}");
    assert!(said.contains("rwv fetch"), "{said}");
    assert_eq!(weave.on()[..2], ["feat", "feat"], "{said}");
    assert_eq!(git_in(weave.lib(), &["rev-parse", "HEAD"]), stood);
}

#[test]
fn a_member_whose_clone_is_gone_is_cloned_and_comes_onto_the_new_branch() {
    let weave = Weave::new();
    std::fs::remove_dir_all(weave.lib()).unwrap();

    let said = weave.done(&["branch", "create", "feat"]);

    assert_eq!(weave.on(), ["feat"; 3].map(str::to_owned), "{said}");
    let status = weave.done(&["status"]);
    assert!(!status.contains("unaligned"), "{status}");
}

#[test]
fn a_declared_branch_only_the_remote_has_comes_with_what_it_takes_in_from() {
    let weave = Weave::new();
    let lib = weave.lib();
    git_in(&lib, &["push", "-q", "origin", "main:dev"]);
    git_in(&lib, &["fetch", "-q", "origin"]);
    weave.with_dev_declared();

    let said = weave.done(&["branch", "create", "rel", "--declared"]);

    assert_eq!(weave.on(), ["rel", "main", "dev"], "{said}");
    let upstream = ["rev-parse", "--abbrev-ref", "dev@{upstream}"];
    assert_eq!(git_in(&lib, &upstream), "origin/dev");
}

#[test]
fn a_member_whose_branch_takes_in_from_another_name_stays_and_the_create_ends_in_3() {
    let weave = Weave::new();
    let lib = weave.lib();
    git_in(&lib, &["push", "-q", "origin", "main"]);
    git_in(&lib, &["fetch", "-q", "origin"]);
    git_in(&lib, &["branch", "-q", "dev", "main"]);
    git_in(&lib, &["branch", "-q", "-u", "origin/main", "dev"]);
    weave.with_dev_declared();

    let out = weave.run(&["branch", "create", "rel", "--declared"]);

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(3), "{said}");
    assert!(said.contains("created rel"), "{said}");
    assert_eq!(weave.on(), ["rel", "main", "main"], "{said}");
}

#[test]
fn a_create_from_a_commit_on_no_branch_keeps_it_as_a_restore_point() {
    let weave = Weave::new();
    let project = weave.project();
    git_in(&project, &["checkout", "-q", "--detach"]);
    write(&project, "lone.txt", "lone\n");
    git_in(&project, &["add", "lone.txt"]);
    git_in(&project, &["commit", "-qm", "on no branch"]);
    let lone = git_in(&project, &["rev-parse", "HEAD"]);

    let said = weave.done(&[
        "branch", "create", "feat", "--target", "main", "--at", "main",
    ]);

    assert_eq!(weave.on()[0], "feat", "{said}");
    let kept = git_in(
        &project,
        &["for-each-ref", "refs/rwv/backup", "--contains", &lone],
    );
    assert!(!kept.is_empty(), "{said}");
}

#[test]
fn a_sparse_member_at_its_pin_comes_onto_the_new_branch() {
    let weave = Weave::new();
    git_in(
        weave.lib(),
        &["sparse-checkout", "set", "--no-cone", "/README"],
    );

    let said = weave.done(&["branch", "create", "feat"]);

    assert_eq!(weave.on(), ["feat"; 3].map(str::to_owned), "{said}");
}

#[test]
fn a_member_stopped_in_a_merge_is_judged_on_that_alone() {
    for (on, args, ends) in [
        ("main", &["branch", "create", "new"][..], 1),
        ("main", &["switch", "--detach", "HEAD"], 1),
        ("feat", &["branch", "set-mode", "feat", "declared"], 3),
    ] {
        let weave = Weave::new();
        if on == "feat" {
            weave.done(&["branch", "create", "feat"]);
        }
        let lib = weave.lib();
        for (branch, text) in [("side", "theirs\n"), (on, "ours\n")] {
            let to = if branch == "side" { "-qc" } else { "-q" };
            git_in(&lib, &["switch", to, branch]);
            write(&lib, "README", text);
            git_in(&lib, &["commit", "-qam", text]);
            if branch == "side" {
                git_in(&lib, &["branch", "-q", "-f", on, "side~1"]);
            }
        }
        assert!(!git_out(&lib, &["merge", "side"]).status.success());
        let stood = git_in(&lib, &["status", "--porcelain=2", "--branch"]);

        let out = weave.run(args);

        let said = describe(&out);
        assert_eq!(out.status.code(), Some(ends), "{args:?}: {said}");
        let judged = format!("{LIB}: edits mid-operation");
        assert!(said.contains(&judged), "{args:?}: {said}");
        assert!(!said.contains("unresolved"), "{args:?}: {said}");
        let stands = git_in(&lib, &["status", "--porcelain=2", "--branch"]);
        assert_eq!(stands, stood, "{args:?}: {said}");
    }
}
