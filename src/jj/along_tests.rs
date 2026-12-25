//! What becomes of uncommitted edits when the branch under them moves to a new
//! tip, and what is left where the move refuses or is killed.

use super::along::Moved;
use super::change::Edits;
use super::engine::{Session, Settle};
use super::integrate::Side;
use super::present::head::RefMove;
use super::present::second_opinion::{Decides, First};
use super::present::stops;
use super::revert::Refused;
use super::write::Said;
use super::write_tests::{killed_at, part, passed, STEPS};
use super::{gix_at, jj_vcs, undo};
use crate::git::shared::{RwvRef, RWV_REF_ROOT};
use crate::oplog::entry::{inverse, Who};
use crate::oplog::{running, Change, Entry, Log};
use crate::vcs::{CommitId, Held, HeldWhy, On, RawRefName, VcsError, VcsErrorKind, Why};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = crate::test_env::command("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?}: {said}");
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

fn put(dir: &Path, path: &str, text: &str) {
    let at = dir.join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, text).unwrap();
}

fn id(dir: &Path, name: &str) -> CommitId {
    CommitId::parse(&git(dir, &["rev-parse", name])).unwrap()
}

/// Nine lines, with those of `changed` in place of their own.
fn lines(changed: &[(usize, &str)]) -> String {
    let line = |n: usize| match changed.iter().find(|(at, _)| *at == n) {
        Some((_, text)) => format!("{text}\n"),
        None => format!("{n}\n"),
    };
    (1..=9).map(line).collect()
}

/// A checkout on `topic`, one commit off `main`, and `to`, that commit copied
/// onto what `main` got since.
struct Fixture {
    root: tempfile::TempDir,
    dir: PathBuf,
    from: CommitId,
    to: CommitId,
}

/// All a person sees of a checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    head: String,
    branches: String,
    status: String,
    index: String,
    files: BTreeMap<String, String>,
}

fn seen(dir: &Path) -> Seen {
    let all = git(dir, &["status", "--porcelain", "--ignored", "-uall"]);
    let theirs = |line: &&str| !line.starts_with("!! .jj/");
    let status = all.lines().filter(theirs).collect::<Vec<_>>().join("\n");
    let tracked = git(dir, &["ls-files"]);
    let unlisted = status.lines().filter_map(|line| line.get(3..));
    let read = |path: &str| Some((path.to_owned(), std::fs::read(dir.join(path)).ok()?));
    let files = tracked.lines().chain(unlisted).filter_map(read);
    Seen {
        head: git(dir, &["symbolic-ref", "HEAD"]),
        branches: git(dir, &["for-each-ref", "refs/heads"]),
        index: git(dir, &["ls-files", "--stage"]),
        files: files
            .map(|(path, held)| (path, String::from_utf8(held).unwrap()))
            .collect(),
        status,
    }
}

impl Fixture {
    fn new(comes_in: impl FnOnce(&Path)) -> Self {
        Self::with(|_| {}, comes_in)
    }

    fn with(at_first: impl FnOnce(&Path), comes_in: impl FnOnce(&Path)) -> Self {
        let root = crate::tempdir().unwrap();
        let dir = crate::path_spelling::resolve(root.path())
            .unwrap()
            .join("repo");
        std::fs::create_dir(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        crate::git::LineEndings::Verbatim.pin(&dir);
        put(&dir, "f", &lines(&[]));
        put(&dir, "s", "old\n");
        at_first(&dir);
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "base"]);
        git(&dir, &["switch", "-qc", "topic"]);
        put(&dir, "t", "topic\n");
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "topic"]);
        let from = id(&dir, "HEAD");
        git(&dir, &["switch", "-q", "main"]);
        comes_in(&dir);
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "comes in"]);
        git(&dir, &["switch", "-q", "--detach"]);
        git(&dir, &["cherry-pick", from.as_str()]);
        let to = id(&dir, "HEAD");
        git(&dir, &["switch", "-q", "topic"]);
        Self {
            root,
            dir,
            from,
            to,
        }
    }

    /// What comes in changes the first line of `f`.
    fn first_line() -> Self {
        Self::new(|dir| put(dir, "f", &lines(&[(1, "in")])))
    }

    fn edit(&self, path: &str, text: &str) -> &Self {
        put(&self.dir, path, text);
        self
    }

    fn git(&self, args: &[&str]) -> &Self {
        git(&self.dir, args);
        self
    }

    /// A commit on `at` that puts `text` at `path`, on no branch.
    fn commit_on(&self, at: &CommitId, path: &str, text: &str) -> CommitId {
        let other = self.root.path().join("other");
        let there = other.to_str().unwrap();
        self.git(&["worktree", "add", "-q", "--detach", there, at.as_str()]);
        put(&other, path, text);
        git(&other, &["add", "."]);
        git(&other, &["commit", "-qm", path]);
        let made = id(&other, "HEAD");
        self.git(&["worktree", "remove", there]);
        made
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.dir.join(path)).unwrap()
    }

    fn status(&self) -> String {
        git(&self.dir, &["status", "--porcelain"])
    }

    fn moves(&self) -> Result<Vec<String>, VcsError> {
        moves(&self.dir, &self.from, &self.to)
    }

    /// The move, and what the log holds of it.
    fn logged(&self) -> (Result<Vec<String>, VcsError>, Option<Entry>) {
        records_a_sync(&self.dir);
        let done = self.moves();
        (done, running::returned(None).unwrap())
    }

    fn moved(&self) {
        assert_eq!(
            git(&self.dir, &["symbolic-ref", "HEAD"]),
            "refs/heads/topic"
        );
        assert_eq!(id(&self.dir, "topic"), self.to);
    }

    fn agrees(&self) {
        let before = seen(&self.dir);
        Session::open(&self.dir).unwrap();
        assert_eq!(seen(&self.dir), before, "opened again, nothing moves");
    }
}

fn records_a_sync(dir: &Path) {
    let primary = dir.parent().unwrap().to_path_buf();
    running::writes(running::Verb {
        primary: primary.clone(),
        workspace: primary,
        name: "sync",
        goes: running::Goes::Fresh,
        tips: Box::new(Vec::new),
    });
}

pub(super) fn moves(dir: &Path, from: &CommitId, to: &CommitId) -> Result<Vec<String>, VcsError> {
    let first = First {
        side_kept: Box::new(|_| None::<Side>),
        members: None,
    };
    let mut session = Session::deciding(dir, Decides::Every(first))?;
    session.move_along(Moved {
        branch: &RawRefName::new("topic"),
        from,
        to,
        copies: &[(from.clone(), Some(to.clone()))],
    })
}

/// The paths `refused` names, all for one reason.
fn held(refused: Result<Vec<String>, VcsError>, why: HeldWhy) -> Vec<String> {
    let refused = refused.unwrap_err();
    let Some(Why::EditsHeld(held)) = refused.why() else {
        panic!("{refused:?}");
    };
    assert!(held.iter().all(|held| held.why == why), "{held:?}");
    held.iter().map(|Held { path, .. }| path.clone()).collect()
}

/// The commit `entry` keeps the checkout as it was in, held by the store for as
/// long as the entry is in the log, as is the one of what stands there now.
fn kept(dir: &Path, entry: &Entry) -> Option<String> {
    let changes = entry.changes();
    let (kept, left) = changes.iter().find_map(|change| match change {
        Change::EditsMoved { found, left, .. } => Some((found.clone(), left.clone())),
        _ => None,
    })?;
    let held = format!("{}{}", RwvRef::Log.prefix(), entry.head.id);
    for commit in [&kept, &left] {
        git(dir, &["merge-base", "--is-ancestor", commit, &held]);
    }
    let left = CommitId::parse(&left).unwrap();
    assert!(super::checkout::holds(dir, &left).unwrap());
    Some(kept)
}

fn tree(dir: &Path, at: &str) -> String {
    git(dir, &["ls-tree", "-r", at])
}

/// `git ls-files --stage` as `git ls-tree -r` would say it.
fn as_tree(index: &str) -> String {
    let line = |line: &str| {
        let (entry, path) = line.split_once('\t').unwrap();
        let [mode, id, "0"] = entry.split(' ').collect::<Vec<_>>()[..] else {
            panic!("{line}");
        };
        format!("{mode} blob {id}\t{path}")
    };
    index.lines().map(line).collect::<Vec<_>>().join("\n")
}

#[test]
fn an_edit_apart_from_what_comes_in_moves_along_and_is_no_longer_staged() {
    let f = Fixture::first_line();
    f.edit("f", &lines(&[(9, "mine")])).git(&["add", "f"]);

    assert_eq!(f.moves().unwrap(), [""; 0]);

    f.moved();
    assert_eq!(f.status(), " M f");
    assert_eq!(f.read("f"), lines(&[(1, "in"), (9, "mine")]));
    f.agrees();
}

#[test]
fn an_edit_next_to_a_line_that_comes_in_is_in_conflict_with_it() {
    let f = Fixture::first_line();
    f.edit("f", &lines(&[(2, "mine")]));

    assert_eq!(f.moves().unwrap(), ["f"]);

    f.moved();
    let text = f.read("f");
    assert!(text.contains("in\n") && text.contains("mine\n"), "{text}");
    assert_eq!(f.status(), "UU f", "{text}");
    f.agrees();
}

fn on_the_same_line() -> Fixture {
    let f = Fixture::first_line();
    f.edit("f", &lines(&[(1, "mine")]));
    f
}

#[test]
fn an_edit_on_a_line_that_comes_in_is_unmerged_and_no_branch_holds_it() {
    let f = on_the_same_line();
    let private = |dir: &Path| -> Vec<String> {
        let all = std::fs::read_dir(dir.join(".git")).unwrap();
        let mut names: Vec<_> = all
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    Session::open(&f.dir).unwrap();
    let before = private(&f.dir);

    assert_eq!(f.moves().unwrap(), ["f"]);

    f.moved();
    assert_eq!(f.status(), "UU f");
    let text = f.read("f");
    for part in [
        "<<<<<<<", "\nin\n", "=======", "\nmine\n", ">>>>>>>", "\n9\n",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    for (stage, line) in [(1, "1"), (2, "in"), (3, "mine")] {
        let held = git(&f.dir, &["show", &format!(":{stage}:f")]);
        assert_eq!(held.lines().next(), Some(line), "stage {stage}");
    }
    for (at, files) in [("HEAD", "f\ns\nt"), ("main", "f\ns"), ("topic", "f\ns\nt")] {
        let commit = git(&f.dir, &["cat-file", "commit", at]);
        assert!(!commit.contains("jj:trees"), "{at}: {commit}");
        assert_eq!(git(&f.dir, &["ls-tree", "--name-only", at]), files);
    }
    assert_eq!(private(&f.dir), before, "nothing notes the conflict");
    assert!(stops::kind(gix_at(&f.dir).unwrap().git_dir()).is_none());
    assert_eq!(git(&f.dir, &["for-each-ref", RWV_REF_ROOT]), "");
    f.agrees();
}

#[test]
fn a_conflict_in_edits_ends_the_verb_and_its_entry() {
    let f = on_the_same_line();

    let (done, entry) = f.logged();

    assert_eq!(done.unwrap(), ["f"]);
    let entry = entry.unwrap();
    assert_eq!(entry.reads(), crate::oplog::entry::Stands::Ended);
}

#[test]
fn a_branch_is_not_moved_to_a_commit_in_conflict() {
    use pollster::FutureExt as _;
    let f = on_the_same_line();
    let mut session = Session::open(&f.dir).unwrap();
    let to = session.commit(&f.to).unwrap();
    let conflicted = super::engine::along(
        &session.wc().unwrap().tree(),
        &session.commit(&f.from).unwrap().tree(),
        &to.tree(),
    )
    .unwrap();
    let super::engine::Along::Made(conflicted) = conflicted else {
        panic!("nothing was in conflict before");
    };
    assert!(conflicted.has_conflict());
    let mut tx = session.transaction();
    let made = tx
        .repo_mut()
        .new_commit(to.parent_ids().to_vec(), conflicted);
    let made = made.write().block_on().unwrap();
    let made = super::engine::rwv_id(made.id());
    session.repo = tx.commit("a copy in conflict").block_on().unwrap();
    drop(session);
    let before = seen(&f.dir);

    moves(&f.dir, &f.from, &made).unwrap_err();

    assert_eq!(seen(&f.dir), before);
}

#[test]
fn a_file_staged_and_edited_again_is_kept_with_both_versions() {
    for (staged, edited, status) in [(1, 1, "UU f"), (5, 9, " M f")] {
        let f = Fixture::first_line();
        f.edit("f", &lines(&[(staged, "staged")]))
            .git(&["add", "f"]);
        f.edit("f", &lines(&[(edited, "edited")]));
        let before = seen(&f.dir);

        let (done, entry) = f.logged();

        done.unwrap();
        assert_eq!(f.status(), status);
        let kept = kept(&f.dir, &entry.unwrap()).unwrap();
        for (path, text) in &before.files {
            let held = git(&f.dir, &["show", &format!("{kept}:{path}")]);
            assert_eq!(held, text.trim_end(), "{path}");
        }
        assert_eq!(tree(&f.dir, &format!("{kept}^2")), as_tree(&before.index));
        assert_eq!(
            git(&f.dir, &["rev-parse", &format!("{kept}^1")]),
            f.from.as_str()
        );
        f.agrees();
    }
}

#[test]
fn a_version_only_the_index_holds_is_kept_where_what_comes_in_takes_its_place() {
    let f = Fixture::first_line();
    f.edit("f", &lines(&[(5, "staged")])).git(&["add", "f"]);
    f.edit("f", &lines(&[]));

    let (done, entry) = f.logged();

    assert_eq!(done.unwrap(), [""; 0]);
    assert_eq!(f.status(), "");
    let kept = kept(&f.dir, &entry.unwrap()).unwrap();
    let held = git(&f.dir, &["show", &format!("{kept}^2:f")]);
    assert_eq!(held, lines(&[(5, "staged")]).trim_end());
}

#[test]
fn what_nothing_incoming_touches_stays_staged_as_it_was() {
    let f = Fixture::first_line();
    f.edit("s", "staged\n").edit("new", "staged\n");
    f.git(&["add", "s", "new"]);
    f.edit("s", "edited\n").edit("new", "edited\n");
    f.edit("f", &lines(&[(1, "mine")]));
    let staged = |f: &Fixture| git(&f.dir, &["ls-files", "--stage", "s", "new"]);
    let before = staged(&f);

    assert_eq!(f.moves().unwrap(), ["f"]);

    assert_eq!(staged(&f), before);
    assert_eq!(f.status(), "UU f\nAM new\nMM s");
    assert_eq!(
        (f.read("s"), f.read("new")),
        ("edited\n".into(), "edited\n".into())
    );
    f.agrees();
}

#[test]
fn what_a_move_leaves_is_kept_where_a_submodule_moves_too() {
    let points_at = |dir: &Path, at: &str| {
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let entry = format!("160000,{},sub", at.repeat(40));
        git(dir, &["update-index", "--add", "--cacheinfo", &entry]);
    };
    let f = Fixture::with(
        |dir| points_at(dir, "1"),
        |dir| {
            put(dir, "f", &lines(&[(1, "in")]));
            points_at(dir, "2");
        },
    );
    f.edit("f", &lines(&[(9, "mine")])).git(&["add", "f"]);
    let before = seen(&f.dir);

    let (done, entry) = f.logged();

    assert_eq!(done.unwrap(), [""; 0]);
    assert!(git(&f.dir, &["ls-files", "--stage", "sub"]).contains("2222"));
    let entry = entry.unwrap();
    assert!(kept(&f.dir, &entry).is_some());
    undone(&f, &entry).unwrap();
    assert_eq!(seen(&f.dir), before);
}

#[test]
fn edits_nothing_incoming_touches_are_not_kept_apart() {
    let f = Fixture::first_line();
    f.edit("s", "edited\n").edit("mine", "untracked\n");

    let (done, entry) = f.logged();

    assert_eq!(done.unwrap(), [""; 0]);
    assert_eq!(f.status(), " M s\n?? mine");
    assert_eq!(kept(&f.dir, &entry.unwrap()), None);
}

#[test]
fn an_edited_file_the_incoming_side_deleted_stays_beside_its_deletion() {
    let f = Fixture::new(|dir| std::fs::remove_file(dir.join("f")).unwrap());
    f.edit("f", &lines(&[(9, "mine")]));

    assert_eq!(f.moves().unwrap(), ["f"]);

    f.moved();
    assert_eq!(f.status(), "DU f");
    assert!(f.read("f").contains("mine\n"));
    f.agrees();
}

#[test]
fn a_file_deleted_here_and_edited_there_stands_as_it_came_in() {
    let f = Fixture::first_line();
    std::fs::remove_file(f.dir.join("f")).unwrap();

    assert_eq!(f.moves().unwrap(), ["f"]);

    f.moved();
    assert_eq!(f.status(), "UD f");
    assert_eq!(f.read("f"), lines(&[(1, "in")]));
    f.agrees();
}

#[test]
fn a_binary_file_both_sides_changed_is_the_incoming_one_and_the_entry_holds_the_edit() {
    let f = Fixture::with(|dir| put(dir, "b", "\0old"), |dir| put(dir, "b", "\0in"));
    f.edit("b", "\0mine");

    let (done, entry) = f.logged();

    assert_eq!(done.unwrap(), ["b"]);
    assert_eq!(f.status(), "UU b");
    assert_eq!(f.read("b"), "\0in");
    let kept = kept(&f.dir, &entry.unwrap()).unwrap();
    assert_eq!(git(&f.dir, &["show", &format!("{kept}:b")]), "\0mine");
    f.agrees();
    let next = f.commit_on(&f.to, "s", "next\n");
    assert_eq!(
        held(moves(&f.dir, &f.to, &next), HeldWhy::Unresolved),
        ["b"]
    );
}

#[test]
fn an_edited_file_where_a_directory_comes_in_leaves_all_as_it_was() {
    let f = Fixture::new(|dir| {
        std::fs::remove_file(dir.join("f")).unwrap();
        put(dir, "f/below", "in\n");
    });
    f.edit("f", &lines(&[(9, "mine")]));
    let before = seen(&f.dir);

    assert_eq!(held(f.moves(), HeldWhy::EditedAndMoved), ["f"]);

    assert_eq!(seen(&f.dir), before);
}

#[test]
fn an_edit_follows_a_file_the_incoming_side_renamed() {
    let f = Fixture::new(|dir| std::fs::rename(dir.join("f"), dir.join("g")).unwrap());
    f.edit("f", &lines(&[(9, "mine")])).git(&["add", "f"]);

    assert_eq!(f.moves().unwrap(), [""; 0]);

    f.moved();
    assert_eq!(f.status(), " M g");
    assert_eq!(f.read("g"), lines(&[(9, "mine")]));
    assert!(!f.dir.join("f").exists());
    f.agrees();
}

#[test]
fn a_file_renamed_and_staged_here_takes_the_incoming_edit_and_stays_staged() {
    let f = Fixture::first_line();
    f.git(&["mv", "f", "g"]);

    assert_eq!(f.moves().unwrap(), [""; 0]);

    f.moved();
    assert_eq!(f.read("g"), lines(&[(1, "in")]));
    assert_eq!(f.status(), " D f\nA  g");
    f.agrees();
}

#[test]
fn a_file_both_sides_added_is_unmerged() {
    let f = Fixture::new(|dir| put(dir, "new", "in\n"));
    f.edit("new", "mine\n").git(&["add", "new"]);

    assert_eq!(f.moves().unwrap(), ["new"]);

    assert_eq!(f.status(), "AA new");
    f.agrees();
}

#[test]
fn an_untracked_file_in_the_way_ignored_or_not_leaves_all_as_it_was() {
    for rule in ["", "new\n"] {
        let f = Fixture::new(|dir| put(dir, "new", "in\n"));
        std::fs::write(f.dir.join(".git/info/exclude"), rule).unwrap();
        f.edit("new", "mine\n").edit("f", &lines(&[(9, "mine")]));
        let before = seen(&f.dir);

        let (refused, entry) = f.logged();

        let refused = refused.unwrap_err();
        assert_eq!(
            refused.kind(),
            VcsErrorKind::UntrackedCollision,
            "{refused:?}"
        );
        assert_eq!(seen(&f.dir), before);
        assert!(entry.is_none(), "{entry:?}");
    }
}

#[test]
fn edits_in_conflict_are_left_until_neither_the_index_nor_a_marker_says_so() {
    let f = on_the_same_line();
    assert_eq!(f.moves().unwrap(), ["f"]);
    let next = f.commit_on(&f.to, "s", "next\n");
    let shown = f.read("f");
    let left = || {
        let before = seen(&f.dir);
        assert_eq!(
            held(moves(&f.dir, &f.to, &next), HeldWhy::Unresolved),
            ["f"]
        );
        assert_eq!(seen(&f.dir), before);
    };

    left();
    f.git(&["reset", "-q", "f"]);
    left();

    let f = on_the_same_line();
    f.moves().unwrap();
    let next = f.commit_on(&f.to, "s", "next\n");
    f.edit("f", &lines(&[(1, "both")]));
    assert_eq!(
        held(moves(&f.dir, &f.to, &next), HeldWhy::Unresolved),
        ["f"]
    );
    f.git(&["add", "f"]);
    assert_eq!(moves(&f.dir, &f.to, &next).unwrap(), [""; 0]);
    assert_eq!(id(&f.dir, "HEAD"), next);
    assert_eq!(f.status(), "M  f");
    assert_eq!(f.read("f"), lines(&[(1, "both")]));
    assert!(shown.contains("<<<<<<<"));
}

/// Move the checkout and its branch as every verb that lands or advances does.
fn settle(dir: &Path, from: &CommitId, to: &CommitId) -> Result<(), VcsError> {
    let topic = RawRefName::new("topic");
    let settle = Settle {
        moves: vec![RefMove::branch(&topic, Some(from), Some(to))],
        ..Settle::at(On::Branch {
            name: topic.clone(),
            tip: Some(to.clone()),
        })
    };
    Session::open(dir)?.settle(settle, Said::of("rwv: advance"))
}

#[test]
fn a_move_that_carries_edits_refuses_a_conflict_in_them_and_leaves_one_that_stands() {
    let f = on_the_same_line();
    let before = seen(&f.dir);
    let refused = settle(&f.dir, &f.from, &f.to).map(|()| Vec::new());
    assert_eq!(held(refused, HeldWhy::EditedAndMoved), ["f"]);
    assert_eq!(seen(&f.dir), before);

    f.moves().unwrap();
    let before = seen(&f.dir);
    let next = f.commit_on(&f.to, "s", "next\n");
    let refused = settle(&f.dir, &f.to, &next).map(|()| Vec::new());
    assert_eq!(held(refused, HeldWhy::Unresolved), ["f"]);
    let now = seen(&f.dir);
    assert_eq!(now, before);

    let same = git(
        &f.dir,
        &[
            "commit-tree",
            "topic^{tree}",
            "-p",
            "topic",
            "-m",
            "same files",
        ],
    );
    let same = CommitId::parse(&same).unwrap();
    settle(&f.dir, &f.to, &same).unwrap();
    assert_eq!(id(&f.dir, "HEAD"), same);
    assert_eq!(
        (f.status(), f.read("f")),
        ("UU f".into(), before.files["f"].clone())
    );
    f.agrees();
}

#[test]
fn a_checkout_whose_branch_moved_without_its_files_takes_its_edits_along() {
    let f = Fixture::first_line();
    f.edit("s", "mine\n");
    Session::open(&f.dir).unwrap();
    let between = f.commit_on(&f.from, "b", "elsewhere\n");
    f.git(&["update-ref", "refs/heads/topic", between.as_str()]);

    let next = f.commit_on(&between, "f", &lines(&[(1, "in")]));
    assert_eq!(moves(&f.dir, &between, &next).unwrap(), [""; 0]);

    assert_eq!(id(&f.dir, "HEAD"), next);
    assert_eq!(f.status(), " M s");
    assert_eq!(f.read("b"), "elsewhere\n");
    assert_eq!(f.read("f"), lines(&[(1, "in")]));
    f.agrees();
}

/// Edits in conflict, beside one staged and edited again, one that merges, and
/// one of a file that goes.
fn with_every_kind_of_edit(attributes: &str) -> Fixture {
    let f = Fixture::with(
        |dir| {
            put(dir, "goes", "old\n");
            put(dir, "merges", &lines(&[]));
            put(dir, ".gitattributes", attributes);
        },
        |dir| {
            put(dir, "f", &lines(&[(1, "in")]));
            put(dir, "merges", &lines(&[(1, "in")]));
            put(dir, "comes/new", "in\n");
            std::fs::remove_file(dir.join("goes")).unwrap();
        },
    );
    f.edit("f", &lines(&[(1, "mine")]));
    f.edit("goes", "mine\n");
    f.edit("s", "staged\n")
        .git(&["add", "s"])
        .edit("s", "edited\n");
    f.edit("merges", &lines(&[(9, "mine")]))
        .git(&["add", "merges"]);
    f
}

fn part_of(f: &Fixture, logged: bool) -> serde_json::Value {
    let (from, to) = (f.from.as_str(), f.to.as_str());
    serde_json::json!({"dir": f.dir, "from": from, "to": to, "logged": logged})
}

fn move_part(part: &serde_json::Value) {
    let id = |name: &str| CommitId::parse(part[name].as_str().unwrap()).unwrap();
    let dir = Path::new(part["dir"].as_str().unwrap());
    if part["logged"] == true {
        records_a_sync(dir);
    }
    moves(dir, &id("from"), &id("to")).unwrap();
}

/// Each step of the move's write, as [`killed_at`] takes one.
fn stopping_points() -> Vec<String> {
    let f = with_every_kind_of_edit("");
    let since = passed().len();
    f.moves().unwrap();
    let mut steps = passed().split_off(since);
    steps.retain(|step| step.starts_with("store-"));
    let nth = |n: usize| steps[..=n].iter().filter(|s| **s == steps[n]).count();
    (0..steps.len())
        .map(|n| format!("{}#{}", steps[n], nth(n)))
        .collect()
}

#[test]
fn a_move_killed_at_any_of_its_stopping_points_is_ended_or_taken_back_by_the_next_open() {
    if let Some(part) = part() {
        return move_part(&part);
    }
    let test = "jj::along_tests::a_move_killed_at_any_of_its_stopping_points_is_ended_or_taken_back_by_the_next_open";
    let points = stopping_points();
    let known = ["store-planned", "store-read"]
        .into_iter()
        .chain(STEPS.map(|(name, _)| name));
    assert_eq!(
        points,
        known.map(|name| format!("{name}#1")).collect::<Vec<_>>()
    );
    for (attributes, logged) in [("", false), ("* text eol=crlf\n", false), ("", true)] {
        for point in &points {
            let f = with_every_kind_of_edit(attributes);
            Session::open(&f.dir).unwrap();
            let before = seen(&f.dir);
            killed_at(point, test, &part_of(&f, logged));

            undo::settle_killed(primary_of(&f)).unwrap();
            jj_vcs().open(&f.dir).unwrap();
            Session::open(&f.dir).unwrap();

            let at = format!("after {point} {attributes} {logged}");
            let ends = STEPS
                .iter()
                .any(|(name, ends)| *ends && point.starts_with(name));
            if !ends {
                assert_eq!(seen(&f.dir), before, "{at}");
                f.moves().unwrap();
            }
            f.moved();
            assert_eq!(f.status(), "UU f\nDU goes\n M merges\nMM s", "{at}");
            assert!(f.read("f").contains("mine"), "{at}");
        }
    }
}

#[test]
fn a_half_written_file_is_not_taken_for_an_edit_and_one_edited_since_a_kill_is_kept() {
    if let Some(part) = part() {
        return move_part(&part);
    }
    let test = "jj::along_tests::a_half_written_file_is_not_taken_for_an_edit_and_one_edited_since_a_kill_is_kept";
    for file in ["f", "merges"] {
        let f = with_every_kind_of_edit("");
        let before = seen(&f.dir);
        killed_at("store-files", test, &part_of(&f, false));
        let written = f.read(file);
        assert_ne!(written, before.files[file]);
        f.edit(file, &written[..written.len() / 2]);
        Session::open(&f.dir).unwrap();
        assert_eq!(seen(&f.dir), before, "{file}");

        killed_at("store-files", test, &part_of(&f, false));
        let since = format!("{written}since\n");
        f.edit(file, &since);
        Session::open(&f.dir).unwrap();
        assert_eq!(f.read(file), since);
        assert_eq!(id(&f.dir, "HEAD"), f.from);
    }
}

fn primary_of(f: &Fixture) -> &Path {
    f.dir.parent().unwrap()
}

/// `entry` taken back as `rwv undo` does it, or what stood in the way.
fn undone(f: &Fixture, entry: &Entry) -> Result<Entry, Vec<undo::Obstacle>> {
    let plan = undo::ended(primary_of(f), entry, true).unwrap()?;
    let who = Who::this_process(&primary_of(f).display().to_string());
    Ok(undo::undo(primary_of(f), entry, plan, Vec::new(), who).unwrap())
}

/// The files a refused undo names, all of them edits.
fn named(refused: Result<Entry, Vec<undo::Obstacle>>) -> Vec<String> {
    let refused = refused.expect_err("an edit stands in the way");
    let files = |one: &undo::Obstacle| match one {
        undo::Obstacle::InRepo {
            why: Refused::EditsHeld { held, .. },
            ..
        } => held.iter().map(|held| held.path.clone()).collect(),
        other => vec![format!("not an edit: {other}")],
    };
    refused.iter().flat_map(files).collect()
}

#[test]
fn undo_brings_back_edits_that_merged_and_those_nothing_incoming_touched() {
    let f = Fixture::first_line();
    f.edit("f", &lines(&[(9, "mine")]));
    f.edit("s", "staged\n")
        .git(&["add", "s"])
        .edit("s", "edited\n");
    let before = seen(&f.dir);
    let (done, entry) = f.logged();
    assert_eq!(done.unwrap(), [""; 0]);
    assert_ne!(seen(&f.dir), before);

    undone(&f, &entry.unwrap()).unwrap();

    assert_eq!(seen(&f.dir), before);
}

/// [`seen`], each text with the line ends git stores it with.
fn seen_as_stored(dir: &Path) -> Seen {
    let mut seen = seen(dir);
    for text in seen.files.values_mut() {
        *text = text.replace("\r\n", "\n");
    }
    seen
}

/// Checkouts whose edits a move changes, each by its name.
fn with_edits_that_move() -> Vec<(&'static str, Fixture)> {
    let merges = Fixture::first_line();
    merges.edit("f", &lines(&[(9, "mine")])).git(&["add", "f"]);
    let only_staged = Fixture::first_line();
    only_staged
        .edit("f", &lines(&[(5, "staged")]))
        .git(&["add", "f"])
        .edit("f", &lines(&[]));
    let edited_again = Fixture::first_line();
    edited_again
        .edit("f", &lines(&[(1, "staged")]))
        .git(&["add", "f"])
        .edit("f", &lines(&[(1, "edited")]));
    let deleted = Fixture::first_line();
    deleted.git(&["rm", "-q", "f"]);
    let renamed = Fixture::new(|dir| std::fs::rename(dir.join("f"), dir.join("g")).unwrap());
    renamed.edit("f", &lines(&[(9, "mine")])).git(&["add", "f"]);
    let renamed_here = Fixture::first_line();
    renamed_here.git(&["mv", "f", "g"]);
    let both_added = Fixture::new(|dir| put(dir, "new", "in\n"));
    both_added.edit("new", "mine\n").git(&["add", "new"]);
    let binary = Fixture::with(|dir| put(dir, "b", "\0old"), |dir| put(dir, "b", "\0in"));
    binary.edit("b", "\0mine");
    let untracked_here = Fixture::first_line();
    untracked_here.git(&["rm", "-q", "--cached", "f"]);
    let same_untracked = Fixture::new(|dir| {
        put(dir, "f", &lines(&[(1, "in")]));
        put(dir, "new", "in\n");
    });
    same_untracked
        .edit("new", "in\n")
        .edit("f", &lines(&[(9, "mine")]));
    vec![
        ("taken out of the index here", untracked_here),
        (
            "beside what comes in and is there untracked",
            same_untracked,
        ),
        ("staged, and merges", merges),
        ("staged alone", only_staged),
        ("staged and edited again", edited_again),
        ("deleted here", deleted),
        ("renamed there", renamed),
        ("renamed here", renamed_here),
        ("added on both sides", both_added),
        ("binary", binary),
        ("in conflict", on_the_same_line()),
        ("of every kind", with_every_kind_of_edit("")),
        (
            "of every kind, converted",
            with_every_kind_of_edit("* text eol=crlf\n"),
        ),
    ]
}

#[test]
fn undo_brings_back_files_and_index_as_the_move_found_them_and_undone_it_moves_them_again() {
    for (what, f) in with_edits_that_move() {
        let before = seen_as_stored(&f.dir);
        let (done, entry) = f.logged();
        done.unwrap();
        let moved = seen_as_stored(&f.dir);
        assert_ne!(moved, before, "{what}");

        let undo = undone(&f, &entry.unwrap()).unwrap_or_else(|e| panic!("{what}: {e:?}"));
        assert_eq!(seen_as_stored(&f.dir), before, "{what}");
        f.agrees();

        let again = undone(&f, &undo).unwrap_or_else(|e| panic!("{what}, again: {e:?}"));
        assert_eq!(seen_as_stored(&f.dir), moved, "{what}, moved again");
        f.agrees();

        undone(&f, &again).unwrap_or_else(|e| panic!("{what}, and back: {e:?}"));
        assert_eq!(seen_as_stored(&f.dir), before, "{what}, and back");
    }
}

/// The checkout stands on a commit in conflict in `s`; the one it moves to, on
/// top, settles that and changes the first line of `f`, whose last is edited.
#[test]
fn undo_brings_back_an_edit_onto_the_commit_in_conflict_it_was_made_on() {
    let mut f = Fixture::first_line();
    let git = gix::open(&f.dir).unwrap();
    let ours = f.commit_on(&f.from, "s", "ours\n");
    let theirs = f.commit_on(&f.from, "s", "theirs\n");
    let sides = [&ours, &f.from, &theirs].map(|on| {
        super::present::blobs::tree_of(&git, on)
            .unwrap()
            .to_string()
    });
    let who = "Ann <ann@example.com> 1700000000 +0000";
    let open = format!(
        "tree {}\nparent {}\nauthor {who}\ncommitter {who}\njj:trees {}\n\nopen\n",
        sides[0],
        f.from,
        sides.join(" ")
    );
    let open = gix::prelude::Write::write_buf(&git, gix::objs::Kind::Commit, open.as_bytes());
    let open = super::commit_id(open.unwrap());
    f.git(&["merge", "-q", "--ff-only", open.as_str()]);
    let settled = f.commit_on(&open, "s", "both\n");
    f.to = f.commit_on(&settled, "f", &lines(&[(1, "in")]));
    f.from = open;
    f.edit("f", &lines(&[(9, "mine")])).git(&["add", "f"]);
    f.edit("f", &lines(&[(8, "more"), (9, "mine")]));
    let before = seen(&f.dir);
    let (done, entry) = f.logged();
    done.unwrap();
    f.moved();
    let both = lines(&[(1, "in"), (8, "more"), (9, "mine")]);
    assert_eq!((f.read("f"), f.read("s")), (both, "both\n".to_owned()));

    undone(&f, &entry.unwrap()).unwrap();

    assert_eq!(seen(&f.dir), before);
}

#[test]
fn undo_names_each_moved_edit_that_was_changed_since_and_changes_nothing() {
    type Since = fn(&Fixture);
    let since: [(&str, Since, &[&str]); 5] = [
        (
            "a merged edit, edited on",
            |f| {
                f.edit("merges", &lines(&[(1, "in"), (5, "since"), (9, "mine")]));
            },
            &["merges"],
        ),
        (
            "a merged edit, staged",
            |f| {
                f.git(&["add", "merges"]);
            },
            &["merges"],
        ),
        (
            "a conflict resolved",
            |f| {
                f.edit("f", &lines(&[(1, "both")]));
            },
            &["f"],
        ),
        (
            "a conflict taken as it is",
            |f| {
                f.git(&["add", "f"]);
            },
            &["f"],
        ),
        (
            "two of them",
            |f| {
                f.edit("goes", "since\n").edit("merges", "since\n");
            },
            &["goes", "merges"],
        ),
    ];
    for (what, since, names) in since {
        let f = with_every_kind_of_edit("");
        let (done, entry) = f.logged();
        done.unwrap();
        since(&f);
        let stands = seen(&f.dir);

        assert_eq!(named(undone(&f, &entry.unwrap())), names, "{what}");

        assert_eq!(seen(&f.dir), stands, "{what}");
    }
}

fn undo_part_of(f: &Fixture, entry: &Entry) -> serde_json::Value {
    serde_json::json!({"primary": primary_of(f), "entry": entry.head.id})
}

fn undo_part(part: &serde_json::Value) {
    let root = Path::new(part["primary"].as_str().unwrap());
    let id = part["entry"].as_str().unwrap();
    let entry = Log::in_primary(root).entry(id).unwrap();
    let plan = undo::ended(root, &entry, true).unwrap().unwrap();
    let who = Who::this_process(root.to_str().unwrap());
    undo::undo(root, &entry, plan, Vec::new(), who).unwrap();
}

#[test]
fn an_undo_killed_at_any_step_leaves_every_moved_edit_moved_or_brought_back() {
    if let Some(part) = part() {
        return undo_part(&part);
    }
    let test =
        "jj::along_tests::an_undo_killed_at_any_step_leaves_every_moved_edit_moved_or_brought_back";
    let moved = || {
        let f = with_every_kind_of_edit("");
        let before = seen(&f.dir);
        let (done, entry) = f.logged();
        done.unwrap();
        (f, before, entry.unwrap())
    };
    let (f, _, entry) = moved();
    let since = passed().len();
    undone(&f, &entry).unwrap();
    let points: BTreeSet<String> = passed().split_off(since).into_iter().collect();
    assert!(points.contains("store-index"), "{points:?}");
    for point in points {
        let (f, before, entry) = moved();
        let stood = seen(&f.dir);
        let primary = primary_of(&f);
        killed_at(&format!("{point}#1"), test, &undo_part_of(&f, &entry));

        undo::settle_killed(primary).unwrap();

        if seen(&f.dir) == stood {
            undone(&f, &entry).unwrap();
        }
        assert_eq!(seen(&f.dir), before, "{point}");
        f.agrees();
    }
}

#[test]
fn two_moves_of_one_verb_are_undone_together() {
    for touched_by_the_first in [true, false] {
        let f = Fixture::first_line();
        if touched_by_the_first {
            f.edit("f", &lines(&[(9, "mine")])).git(&["add", "f"]);
        }
        f.edit("s", "mine\n").git(&["add", "s"]);
        let next = f.commit_on(&f.to, "s", "next\n");
        let before = seen(&f.dir);
        records_a_sync(&f.dir);
        assert_eq!(f.moves().unwrap(), [""; 0]);
        assert_eq!(moves(&f.dir, &f.to, &next).unwrap(), ["s"]);
        let entry = running::returned(None).unwrap().unwrap();

        undone(&f, &entry).unwrap();

        assert_eq!(seen(&f.dir), before, "{touched_by_the_first}");
    }
}

/// A staged edit that merges, one of `t`, which nothing incoming touches, and
/// a verb that moves the checkout, lets `between` run, and moves it again.
fn moved_twice(between: impl FnOnce(&Fixture)) -> (Fixture, Seen, Entry) {
    let f = Fixture::first_line();
    f.edit("f", &lines(&[(9, "mine")])).git(&["add", "f"]);
    f.edit("t", "mine\n");
    let before = seen(&f.dir);
    let next = f.commit_on(&f.to, "f", &lines(&[(1, "in again")]));
    let next = f.commit_on(&next, "s", "next\n");
    records_a_sync(&f.dir);
    f.moves().unwrap();
    between(&f);
    moves(&f.dir, &f.to, &next).unwrap();
    let entry = running::returned(None).unwrap().unwrap();
    (f, before, entry)
}

#[test]
fn an_edit_made_between_two_moves_of_one_verb_and_moved_by_the_second_is_named() {
    type Between = fn(&Fixture);
    let cases: [(&str, Between, &str); 3] = [
        (
            "a moved edit, edited on",
            |f| {
                f.edit("f", &lines(&[(1, "in"), (5, "since"), (9, "mine")]));
            },
            "f",
        ),
        (
            "a moved edit, staged",
            |f| {
                f.git(&["add", "f"]);
            },
            "f",
        ),
        (
            "a file that had no edit",
            |f| {
                f.edit("s", "since\n");
            },
            "s",
        ),
    ];
    for (what, between, path) in cases {
        let (f, _, entry) = moved_twice(between);
        let stands = seen(&f.dir);

        assert_eq!(named(undone(&f, &entry)), [path], "{what}");

        assert_eq!(seen(&f.dir), stands, "{what}");
    }
}

#[test]
fn an_edit_made_between_two_moves_that_neither_touches_stays() {
    let (f, before, entry) = moved_twice(|f| {
        f.edit("t", "since\n");
    });

    undone(&f, &entry).unwrap();

    assert_eq!(f.read("t"), "since\n");
    f.edit("t", "mine\n");
    assert_eq!(seen(&f.dir), before);
}

#[test]
fn an_edit_made_after_a_move_that_was_killed_and_before_it_is_made_again_stays() {
    let f = with_every_kind_of_edit("");
    let before = seen(&f.dir);
    let (done, killed) = f.logged();
    done.unwrap();
    let killed = killed.unwrap();
    undone(&f, &killed).unwrap();
    f.edit("s", "since\n");
    let (done, entry) = f.logged();
    done.unwrap();
    let mut entry = entry.unwrap();
    // What a kill between an entry's write and the files' leaves is said so.
    let mut changes = killed.changes();
    let mut back = inverse(&changes);
    back.retain(|change| !matches!(change, Change::EditsMoved { .. }));
    changes.extend(back);
    changes.extend(entry.changes());
    entry.rounds[0].changes = changes;

    undone(&f, &entry).unwrap();

    assert_eq!(f.read("s"), "since\n");
    f.edit("s", "edited\n");
    assert_eq!(seen(&f.dir), before);
}

#[test]
fn an_edit_committed_between_two_moves_is_named_where_undo_takes_its_commit_off() {
    let f = Fixture::first_line();
    f.edit("f", &lines(&[(9, "mine")])).git(&["add", "f"]);
    f.edit("s", "mine\n");
    records_a_sync(&f.dir);
    f.moves().unwrap();
    f.git(&["commit", "-qm", "mine", "f"]);
    let committed = id(&f.dir, "HEAD");
    let next = f.commit_on(&committed, "s", "next\n");
    moves(&f.dir, &committed, &next).unwrap();
    let entry = running::returned(None).unwrap().unwrap();

    let plan = undo::ended(primary_of(&f), &entry, false).unwrap().unwrap();
    let left = plan.left(&entry);
    undone(&f, &entry).unwrap();

    assert_eq!(id(&f.dir, "HEAD"), f.from);
    assert_eq!(f.status(), " M s");
    assert_eq!((f.read("s"), f.read("f")), ("mine\n".into(), lines(&[])));
    assert!(left.iter().any(|line| line.contains(": f.")), "{left:?}");
}

#[test]
fn an_undo_killed_before_its_first_write_is_finished_beside_an_edit_it_does_not_touch() {
    if let Some(part) = part() {
        return undo_part(&part);
    }
    let test = "jj::along_tests::an_undo_killed_before_its_first_write_is_finished_beside_an_edit_it_does_not_touch";
    let f = with_every_kind_of_edit("");
    let before = seen(&f.dir);
    let (done, entry) = f.logged();
    done.unwrap();
    killed_at("undo-logged", test, &undo_part_of(&f, &entry.unwrap()));
    f.edit("mine", "untracked\n");

    undo::settle_killed(primary_of(&f)).unwrap();

    assert_eq!(f.read("mine"), "untracked\n");
    std::fs::remove_file(f.dir.join("mine")).unwrap();
    assert_eq!(seen(&f.dir), before);
}

#[test]
fn a_conflict_a_later_move_left_is_in_the_way_of_undoing_the_first() {
    let f = Fixture::first_line();
    f.edit("f", &lines(&[(9, "mine")])).edit("s", "mine\n");
    let next = f.commit_on(&f.to, "s", "next\n");
    let (done, entry) = f.logged();
    assert_eq!(done.unwrap(), [""; 0]);
    assert_eq!(moves(&f.dir, &f.to, &next).unwrap(), ["s"]);
    let stands = seen(&f.dir);

    assert_eq!(named(undone(&f, &entry.unwrap())), ["s"]);

    assert_eq!(seen(&f.dir), stands);
}

#[test]
fn what_a_verb_that_did_not_end_moved_goes_back_and_no_stop_kept_it() {
    let f = with_every_kind_of_edit("");
    let before = seen(&f.dir);
    let (done, entry) = f.logged();
    done.unwrap();
    let entry = entry.unwrap();

    undo::take_back(primary_of(&f), &entry, &entry.changes()).unwrap();

    assert_eq!(seen(&f.dir), before);
    let (entries, _) = Log::in_primary(primary_of(&f)).entries().unwrap();
    let abort = entries.iter().find(|entry| entry.verb == "abort").unwrap();
    assert!(undo::kept_by(primary_of(&f), abort).unwrap().is_empty());
}

#[test]
fn undo_leaves_an_edit_made_since_where_the_move_changed_nothing() {
    let f = with_every_kind_of_edit("");
    let before = seen(&f.dir);
    let (done, entry) = f.logged();
    done.unwrap();
    f.edit("s", "since\n").edit("mine", "untracked\n");

    undone(&f, &entry.unwrap()).unwrap();

    assert_eq!(
        (f.read("s"), f.read("mine")),
        ("since\n".into(), "untracked\n".into())
    );
    std::fs::remove_file(f.dir.join("mine")).unwrap();
    f.edit("s", "edited\n");
    assert_eq!(seen(&f.dir), before);
}

#[test]
fn an_edit_made_once_the_undo_is_planned_is_kept() {
    for path in ["f", "merges", "s"] {
        let f = with_every_kind_of_edit("");
        let (done, entry) = f.logged();
        done.unwrap();
        let entry = entry.unwrap();
        let plan = undo::ended(primary_of(&f), &entry, true).unwrap().unwrap();
        f.edit(path, "since\n");
        let stands = seen(&f.dir);

        let who = Who::this_process(&primary_of(&f).display().to_string());
        undo::undo(primary_of(&f), &entry, plan, Vec::new(), who).unwrap_err();

        assert_eq!(seen(&f.dir), stands, "{path}");
    }
}

#[test]
fn an_edit_thrown_away_since_stays_away_and_undo_says_so() {
    let f = with_every_kind_of_edit("");
    let before = seen(&f.dir);
    let (done, entry) = f.logged();
    done.unwrap();
    f.git(&["checkout", "-q", "HEAD", "--", "merges"]);
    let entry = entry.unwrap();

    let plan = undo::ended(primary_of(&f), &entry, false).unwrap().unwrap();
    let left = plan.left(&entry);
    let mut thrown_away = left.iter().filter(|line| line.contains("stand no more"));
    assert!(
        matches!((thrown_away.next(), thrown_away.next()), (Some(line), None) if line.contains(": merges.")),
        "{left:?}"
    );
    undone(&f, &entry).unwrap();

    assert_eq!(f.read("merges"), lines(&[]));
    assert_eq!(f.status(), " M f\n M goes\nMM s");
    assert_eq!(f.read("f"), before.files["f"]);
}

#[test]
fn a_moved_edit_committed_since_goes_back_in_its_commit_and_the_others_as_edits() {
    let comes_in = |dir: &Path| {
        put(dir, "f", &lines(&[(1, "in")]));
        put(dir, "g", &lines(&[(1, "in")]));
    };
    let f = Fixture::with(|dir| put(dir, "g", &lines(&[])), comes_in);
    let mine = lines(&[(9, "mine")]);
    f.edit("f", &mine).edit("g", &mine).git(&["add", "f", "g"]);
    let (done, entry) = f.logged();
    assert_eq!(done.unwrap(), [""; 0]);
    f.git(&["commit", "-qm", "mine", "g"]);

    undone(&f, &entry.unwrap()).unwrap();

    assert_eq!(id(&f.dir, "topic^"), f.from);
    assert_eq!(git(&f.dir, &["show", "topic:g"]), mine.trim_end());
    assert_eq!(f.status(), "M  f");
    assert_eq!((f.read("f"), f.read("g")), (mine.clone(), mine));
    f.agrees();
}

#[test]
fn a_checkout_removed_after_a_move_comes_back_with_its_edits_as_the_move_found_them() {
    let mut f = Fixture::first_line();
    let home = f.dir.clone();
    let linked = home.with_file_name("linked");
    git(&home, &["switch", "-q", "main"]);
    git(
        &home,
        &["worktree", "add", "-q", linked.to_str().unwrap(), "topic"],
    );
    f.dir = linked;
    f.edit("f", &lines(&[(9, "mine")])).git(&["add", "f"]);
    f.edit("s", "mine\n");
    let before = seen(&f.dir);
    records_a_sync(&f.dir);
    assert_eq!(f.moves().unwrap(), [""; 0]);
    let checkout = jj_vcs().open(&f.dir).unwrap();
    let stands = checkout.view().unwrap();
    let store = super::store::open(&home.join(".git")).unwrap();
    let linked = store.linked().unwrap();
    linked.remove_checkout(checkout, &stands, None).unwrap();
    let entry = running::returned(None).unwrap().unwrap();

    undone(&f, &entry).unwrap();

    assert_eq!(seen(&f.dir), before);
}

#[test]
fn an_edit_staged_on_a_commit_made_since_is_named_though_the_file_is_as_the_move_left_it() {
    let f = Fixture::first_line();
    let as_it_came = lines(&[(1, "in")]);
    f.edit("f", &as_it_came);
    let (done, entry) = f.logged();
    done.unwrap();
    f.edit("f", &lines(&[(1, "in"), (9, "since")]));
    f.git(&["commit", "-qm", "since", "f"]);
    f.edit("f", &as_it_came).git(&["add", "f"]);
    let stands = seen(&f.dir);

    assert_eq!(named(undone(&f, &entry.unwrap())), ["f"]);

    assert_eq!(seen(&f.dir), stands);
}

#[test]
fn the_entry_holds_all_that_puts_every_edit_back_staged_or_not() {
    let staged_and_edited_again = Fixture::first_line();
    staged_and_edited_again.edit("f", &lines(&[(1, "staged")]));
    staged_and_edited_again.git(&["add", "f"]);
    staged_and_edited_again.edit("f", &lines(&[(1, "edited")]));
    for f in [staged_and_edited_again, with_every_kind_of_edit("")] {
        let before = seen(&f.dir);
        let (done, entry) = f.logged();
        assert!(!done.unwrap().is_empty());
        let kept = kept(&f.dir, &entry.unwrap()).unwrap();

        let topic = RawRefName::new("topic");
        let back = Settle {
            moves: vec![RefMove::branch(&topic, Some(&f.to), Some(&f.from))],
            edits: Edits::Dropped,
            ..Settle::at(On::Branch {
                name: topic.clone(),
                tip: Some(f.from.clone()),
            })
        };
        let mut session = Session::open(&f.dir).unwrap();
        session.settle(back, Said::of("rwv: undo")).unwrap();
        drop(session);
        let kept = CommitId::parse(&kept).unwrap();
        super::checkout::put_whole_back(&f.dir, &kept).unwrap();

        assert_eq!(seen(&f.dir), before);
    }
}
