//! A member's git repository put back from an older copy, under a jj store
//! that names newer commits: what rwv prints is followed word for word, as
//! read in the primary and as read in a workweave, and followed again after
//! the copy is put back once more.

use crate::common;
use crate::common::jj_command::{commit_at, jj, jj_workspace};
use crate::common::unchanged::{assert_unchanged, everything};
use jj_lib::object_id::ObjectId as _;
use jj_lib::ref_name::WorkspaceName;
use jj_lib::repo::Repo as _;
use pollster::FutureExt as _;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const APP: &str = "github/acme/app";

struct Restored {
    weave: common::PushWorkspace,
    seat: PathBuf,
    copy: PathBuf,
    on_no_bookmark: String,
}

fn copy_dir(from: &Path, to: &Path) {
    let copied = common::cleared_env::command("cp")
        .args([Path::new("-R"), from, to])
        .status()
        .unwrap();
    assert!(copied.success());
}

fn commit(dir: &Path, file: &str) {
    std::fs::write(dir.join(file), format!("{file}\n")).unwrap();
    common::git_in(dir, &["add", file]);
    common::git_in(dir, &["commit", "-q", "-m", file]);
}

/// `jj new --no-edit -m <description> <parent>`.
fn commit_with_jj(dir: &Path, parent: &str, description: &str) -> String {
    let mut made = String::new();
    jj(dir, |repo| {
        let parent = commit_at(repo, parent);
        let commit = repo
            .new_commit(vec![parent.id().clone()], parent.tree())
            .set_description(description)
            .write()
            .block_on()
            .unwrap();
        made = commit.id().hex();
    });
    made
}

/// A weave with the workweave `seat`, whose member's repository is copied and
/// worked on in both checkouts, with git and with jj, and then put back. The
/// commit jj made before the copy has a child made since.
fn restored() -> Restored {
    let weave = common::build_workspace("proj", &[(APP, "owned")]);
    let root = weave.workspace.parent().unwrap();
    common::cli::succeed(
        &["workweave", "create", "--project", "proj", "seat"],
        &weave.workspace,
    );
    let at = Restored {
        seat: root.join(".workweaves/proj--seat"),
        copy: root.join("copy.git"),
        on_no_bookmark: String::new(),
        weave,
    };
    let [home, app] = at.members();
    commit(&home, "ahead.txt");
    commit(&app, "two.txt");
    for place in at.places() {
        common::cli::succeed(&["lock", "--commit"], place);
    }
    let main = common::git_in(&home, &["rev-parse", "main"]);
    let on_no_bookmark = commit_with_jj(&home, &main, "a plan");
    copy_dir(&home.join(".git"), &at.copy);
    commit_with_jj(&home, &on_no_bookmark, "a plan for it");
    let at = Restored {
        on_no_bookmark,
        ..at
    };
    at.work_on_and_put_the_copy_back("since");
    at
}

impl Restored {
    fn places(&self) -> [&Path; 2] {
        [&self.weave.workspace, &self.seat]
    }

    fn members(&self) -> [PathBuf; 2] {
        self.places().map(|place| place.join(APP))
    }

    fn work_on_and_put_the_copy_back(&self, file: &str) {
        let [home, app] = self.members();
        for dir in [&home, &app] {
            commit(dir, file);
            jj(dir, |_| {});
        }
        std::fs::remove_dir_all(home.join(".git")).unwrap();
        copy_dir(&self.copy, &home.join(".git"));
    }

    /// The commands `rwv status` in `place` prints for the member, one a line.
    fn printed(&self, place: &Path) -> (String, Vec<String>) {
        let root = self.weave.workspace.parent().unwrap();
        let before = everything(root);
        let said = common::cli::describe(&common::cli::run(&["status"], place));
        assert_unchanged(&before, root, &said);
        assert!(said.contains("log of operations"), "{said}");
        let commands = said
            .lines()
            .map(str::trim)
            .filter(|line| {
                ["git -C ", "mv ", "rwv doctor"]
                    .iter()
                    .any(|c| line.starts_with(c))
            })
            .map(str::to_owned)
            .collect();
        (said, commands)
    }

    /// Follow what is printed in `place`, the last step in both workspaces as
    /// it says; the text.
    fn follow(&self, place: &Path) -> String {
        let (said, commands) = self.printed(place);
        let (last, by_hand) = commands.split_last().expect(&said);
        assert!(
            by_hand.last().is_some_and(|line| line.starts_with("mv ")),
            "{said}"
        );
        for line in by_hand {
            run_as_printed(line, place);
        }
        for place in self.places() {
            run_as_printed(last, place);
        }
        said
    }

    fn assert_works(&self, edited: &[&str]) {
        for (place, dir) in self.places().into_iter().zip(self.members()) {
            let said = common::cli::describe(&common::cli::run(&["status"], place));
            assert!(!said.contains("open jj's store"), "{said}");
            assert!(said.contains("[ok]"), "{said}");
            let status = common::git_in(&dir, &["status", "--porcelain"]);
            let expected: Vec<String> = edited.iter().map(|f| format!("?? {f}")).collect();
            assert_eq!(status.lines().collect::<Vec<_>>(), expected);
            assert_jj_stands_where_git_does(&dir, edited);
        }
        common::git_in(self.members()[0].as_path(), &["fsck", "--no-dangling"]);
    }
}

fn run_as_printed(line: &str, dir: &Path) {
    let out = common::cleared_env::command("sh")
        .args(["-c", line])
        .current_dir(dir)
        .env("PATH", common::path_finding_this_rwv())
        .output()
        .unwrap();
    let said = common::cli::describe(&out);
    assert!(out.status.success(), "{line}: {said}");
}

/// A `jj` command opens the checkout at `dir`, whose files it has on git's
/// HEAD with no more than `edited` beside it.
fn assert_jj_stands_where_git_does(dir: &Path, edited: &[&str]) {
    jj(dir, |_| {});
    let ws = jj_workspace(dir);
    let repo = ws.load_at_head().block_on().unwrap();
    let held = ws.working_copy().operation_id();
    ws.repo_loader().load_operation(held).block_on().unwrap();
    let name: &WorkspaceName = ws.workspace_name();
    let files = repo
        .view()
        .get_wc_commit_id(name)
        .expect("jj has the checkout");
    let files = commit_at(repo.as_ref(), &files.hex());
    let head = common::git_in(dir, &["rev-parse", "HEAD"]);
    assert_eq!(files.parent_ids()[0].hex(), head);
    let changed = common::git_in(dir, &["diff", "--name-only", &head, &files.id().hex()]);
    assert!(
        changed.lines().all(|file| edited.contains(&file)),
        "{changed}"
    );
}

fn operations_in(store: &Path) -> Vec<std::ffi::OsString> {
    let entries = std::fs::read_dir(store.join("repo/op_store/operations")).unwrap();
    let mut found: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
    found.sort();
    found
}

#[test]
fn the_way_out_printed_in_the_primary_or_in_a_workweave_works_in_both_and_loses_nothing() {
    for read_in in [0, 1] {
        let at = restored();
        let home = at.members()[0].clone();
        let log = operations_in(&home.join(".jj"));
        let id = &at.on_no_bookmark[..12];

        let said = at.follow(at.places()[read_in]);

        assert!(said.contains(": a plan)"), "{said}");
        let kept = common::git_in(&home, &["rev-parse", &format!("kept-{id}")]);
        assert_eq!(kept, at.on_no_bookmark);
        assert_eq!(operations_in(&home.join(".jj-set-aside-1")), log);
        at.assert_works(&["since"]);
    }
}

#[test]
fn the_way_out_is_followed_a_second_time_beside_what_the_first_set_aside() {
    let at = restored();
    let home = at.members()[0].clone();
    at.follow(at.places()[0]);
    let first = everything(&home.join(".jj-set-aside-1"));
    for dir in at.members() {
        std::fs::remove_file(dir.join("since")).unwrap();
    }
    at.work_on_and_put_the_copy_back("again");

    at.follow(at.places()[1]);

    assert_unchanged(&first, &home.join(".jj-set-aside-1"), "the second time");
    assert!(home.join(".jj-set-aside-2/repo").is_dir());
    at.assert_works(&["again"]);
}

/// Moves jj's store aside, as printed, and stops before the last step.
fn set_aside() -> Restored {
    let at = restored();
    let (_, commands) = at.printed(at.places()[0]);
    for line in commands.iter().filter(|line| line.starts_with("mv ")) {
        run_as_printed(line, at.places()[0]);
    }
    at
}

#[test]
fn a_verb_that_reads_between_the_move_and_the_last_step_writes_nothing_and_names_that_step() {
    let at = set_aside();
    let root = at.weave.workspace.parent().unwrap();
    let before = everything(root);
    for (place, dir) in at.places().into_iter().zip(at.members()) {
        let said = common::cli::describe(&common::cli::run(&["status"], place));
        assert_unchanged(&before, root, &said);
        let named = said
            .lines()
            .filter(|line| line.contains("`rwv doctor --fix`"));
        let named: Vec<&str> = named.collect();
        assert_eq!(named.len(), 1, "{said}");
        assert!(named[0].contains(&dir.display().to_string()), "{said}");
    }
}

/// Every file of the checkout at `dir`, and what its index holds.
fn files_and_index(dir: &Path) -> (BTreeMap<PathBuf, Vec<u8>>, String) {
    let mut files = everything(dir);
    files.retain(|path, _| {
        let below = path.strip_prefix(dir).unwrap();
        let first = below.iter().next().unwrap().to_string_lossy();
        first != ".git" && !first.starts_with(".jj")
    });
    (files, common::git_in(dir, &["ls-files", "--stage", "-v"]))
}

#[test]
fn the_last_step_leaves_every_uncommitted_edit_and_the_index_as_they_were() {
    let at = set_aside();
    let held = at.members().map(|dir| {
        std::fs::write(dir.join("staged"), "staged\n").unwrap();
        common::git_in(&dir, &["add", "staged"]);
        std::fs::write(dir.join("staged"), "staged, then edited\n").unwrap();
        std::fs::remove_file(dir.join("README")).unwrap();
        let tracked = ["ahead.txt", "two.txt"].map(|file| dir.join(file));
        let tracked = tracked.iter().find(|file| file.exists()).unwrap();
        std::fs::write(tracked, "edited\n").unwrap();
        files_and_index(&dir)
    });
    for place in at.places() {
        run_as_printed("rwv doctor --fix", place);
    }
    for (dir, held) in at.members().iter().zip(held) {
        assert!(files_and_index(dir) == held, "{}", dir.display());
        assert_jj_stands_where_git_does(
            dir,
            &["README", "ahead.txt", "since", "staged", "two.txt"],
        );
    }
}

/// jj alone knew it, and a person who made no branch of it finds it in what
/// was set aside and in the refs that keep it.
#[test]
fn a_commit_no_branch_was_made_of_is_still_in_the_repository_after_the_way_out() {
    let at = set_aside();
    let home = at.members()[0].clone();
    for place in at.places() {
        run_as_printed("rwv doctor --fix", place);
    }
    common::git_in(&home, &["gc", "-q", "--prune=now"]);
    let kept = common::git_in(
        &home,
        &["for-each-ref", "--format=%(subject)", "refs/jj/keep"],
    );
    assert!(kept.lines().any(|subject| subject == "a plan"), "{kept}");
    at.assert_works(&["since"]);
}
