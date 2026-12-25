//! Names git tells apart and a disk may not. Each test asks the disk its
//! fixture stands on, so that it holds on one that folds case and on one that
//! does not.

use super::engine::Session;
use super::write_tests::{comes_to, part};
use super::JjVcs;
use crate::alignment::Departure;
use crate::git::git_command_in_test;
use crate::op_state::{OpId, SavepointKey};
use crate::vcs::{
    BringTo, Brought, CommitId, CommitWhat, EditKind, EditsPolicy, FoundBranch, HeldWhy,
    MoveWarrant, ResolvedRevisionId, RestoreConsent, RestoreTarget, RestoreWhat, SavepointFiling,
    Staging, Vcs as _, VcsError,
};
use jj_lib::backend::TreeValue;
use jj_lib::repo_path::RepoPathBuf;
use pollster::FutureExt as _;
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;

const COMPOSED: &str = "caf\u{e9}";
const DECOMPOSED: &str = "cafe\u{301}";

fn git_fed(dir: &Path, args: &[&str], input: &[u8]) -> String {
    let mut run = git_command_in_test()
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_DATE", "@1700000000 +0000")
        .env("GIT_COMMITTER_DATE", "@1700000000 +0000")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    run.stdin.take().unwrap().write_all(input).unwrap();
    let out = run.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

fn git(dir: &Path, args: &[&str]) -> String {
    git_fed(dir, args, b"")
}

/// `text` is a file, `x:text` an executable one, `->target` a link.
type Tree<'a> = &'a [(&'a str, &'a str)];

/// `git mktree` takes the names `git add` refuses or, on such a disk, cannot
/// tell apart.
fn write_tree(dir: &Path, files: &[(String, String)]) -> String {
    let mut entries = Vec::new();
    let mut below: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for (path, text) in files {
        if let Some((above, rest)) = path.split_once('/') {
            let inside = below.entry(above.to_owned()).or_default();
            inside.push((rest.to_owned(), text.clone()));
            continue;
        }
        let (mode, text) = match (text.strip_prefix("x:"), text.strip_prefix("->")) {
            (Some(text), _) => ("100755", text),
            (_, Some(target)) => ("120000", target),
            _ => ("100644", text.as_str()),
        };
        let blob = git_fed(dir, &["hash-object", "-w", "--stdin"], text.as_bytes());
        entries.push(format!("{mode} blob {blob}\t{path}\0"));
    }
    for (above, files) in below {
        entries.push(format!(
            "040000 tree {}\t{above}\0",
            write_tree(dir, &files)
        ));
    }
    git_fed(dir, &["mktree", "-z"], entries.concat().as_bytes())
}

/// Whether `dir` lists one entry for both names.
fn are_one(dir: &Path, one: &str, other: &str) -> bool {
    let probe = dir.join("are-one");
    std::fs::create_dir(&probe).unwrap();
    std::fs::write(probe.join(one), "").unwrap();
    let same = probe.join(other).symlink_metadata().is_ok();
    std::fs::remove_dir_all(probe).unwrap();
    same
}

type Move = fn(&Repo, usize) -> Result<Brought, VcsError>;

/// A checkout standing on the first of a line of commits, one a tree.
struct Repo {
    tmp: tempfile::TempDir,
    dir: PathBuf,
    commits: Vec<CommitId>,
    folds: bool,
}

impl Repo {
    fn new(trees: &[Tree]) -> Self {
        Self::configured(&[], trees)
    }

    fn configured(config: &[(&str, &str)], trees: &[Tree]) -> Self {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path().join("repo");
        std::fs::create_dir(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        crate::git::LineEndings::Verbatim.pin(&dir);
        for (key, value) in config {
            git(&dir, &["config", key, value]);
        }
        let mut commits: Vec<CommitId> = Vec::new();
        for (n, tree) in trees.iter().enumerate() {
            let files: Vec<_> = tree
                .iter()
                .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
                .collect();
            let tree = write_tree(&dir, &files);
            let message = n.to_string();
            let mut args = vec!["commit-tree", &tree, "-m", &message];
            if let Some(last) = commits.last() {
                args.extend(["-p", last.as_str()]);
            }
            let made = git(&dir, &args);
            commits.push(CommitId::parse(&made).unwrap());
        }
        git(&dir, &["checkout", "-q", "-B", "main", commits[0].as_str()]);
        let folds = are_one(tmp.path(), "name", "NAME");
        Self {
            tmp,
            dir,
            commits,
            folds,
        }
    }

    fn advance(&self, n: usize) -> Result<Brought, VcsError> {
        self.bring(BringTo::Advance {
            to: self.commits[n].clone(),
            warrant: MoveWarrant::FastForward,
        })
    }

    fn detach(&self, n: usize) -> Result<Brought, VcsError> {
        self.bring(BringTo::Detach {
            at: self.commits[n].clone(),
            departure: Departure::granted(),
        })
    }

    fn switch(&self, n: usize) -> Result<Brought, VcsError> {
        let at = self.commits[n].as_str();
        git(&self.dir, &["update-ref", "refs/heads/other", at]);
        let tip = ResolvedRevisionId::from(self.commits[n].clone());
        self.bring(BringTo::Switch {
            branch: FoundBranch::named(self.dir.join(".git"), "other", tip),
            departure: Departure::granted(),
        })
    }

    fn bring(&self, to: BringTo) -> Result<Brought, VcsError> {
        let checkout = JjVcs.open(&self.dir)?;
        let plan = checkout.plan_bring(&checkout.view()?, to)?;
        checkout.bring(plan, None)
    }

    /// Bring the files along after the branch moved to `n` under them.
    fn refresh(&self, n: usize) -> Result<Brought, VcsError> {
        self.refresh_with(n, EditsPolicy::Refuse)
    }

    fn refresh_with(&self, n: usize, edits: EditsPolicy) -> Result<Brought, VcsError> {
        let elsewhere = self.tmp.path().join(format!("elsewhere-{n}"));
        let to = elsewhere.to_str().unwrap();
        git(&self.dir, &["worktree", "add", "-q", "--detach", to]);
        let main = "refs/heads/main";
        git(&elsewhere, &["update-ref", main, self.commits[n].as_str()]);
        let checkout = JjVcs.open(&self.dir)?;
        let plan = checkout.plan_bring(&checkout.view()?, BringTo::BranchTip { edits })?;
        checkout.bring(plan, None)
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::write(self.dir.join(path), text).unwrap();
    }

    fn respell(&self, from: &str, to: &str) {
        std::fs::rename(self.dir.join(from), self.dir.join(to)).unwrap();
        assert!(self.disk().iter().any(|(path, _)| path.starts_with(to)));
    }

    /// Every file of the checkout as the disk spells it, with what it holds.
    fn disk(&self) -> Vec<(String, String)> {
        fn walk(dir: &Path, above: &str, found: &mut Vec<(String, String)>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let name = entry.file_name().into_string().unwrap();
                if above.is_empty() && (name == ".git" || name == ".jj") {
                    continue;
                }
                let path = format!("{above}{name}");
                let kind = entry.file_type().unwrap();
                if kind.is_dir() {
                    walk(&entry.path(), &format!("{path}/"), found);
                } else if kind.is_symlink() {
                    let target = std::fs::read_link(entry.path()).unwrap();
                    found.push((path, format!("->{}", target.display())));
                } else {
                    found.push((path, std::fs::read_to_string(entry.path()).unwrap()));
                }
            }
        }
        let mut found = Vec::new();
        walk(&self.dir, "", &mut found);
        found.sort();
        found
    }

    fn holds(&self, files: Tree) {
        let mut wanted: Vec<_> = files
            .iter()
            .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
            .collect();
        wanted.sort();
        assert_eq!(self.disk(), wanted);
    }

    fn status(&self) -> String {
        git(&self.dir, &["status", "--porcelain", "-uall"])
    }

    fn stands_on(&self, n: usize) {
        assert_eq!(
            git(&self.dir, &["rev-parse", "HEAD"]),
            self.commits[n].as_str()
        );
    }

    /// The paths rwv calls edited, untracked ones apart.
    fn edited(&self) -> Vec<String> {
        let view = JjVcs.open(&self.dir).unwrap().view().unwrap();
        view.edits
            .into_iter()
            .filter(|edit| edit.kind != EditKind::Untracked)
            .map(|edit| edit.path)
            .collect()
    }

    /// jj's commit of the files, read anew, holds what HEAD's does.
    fn jj_is_clean(&self) {
        let session = Session::open(&self.dir).unwrap();
        let head = CommitId::parse(&git(&self.dir, &["rev-parse", "HEAD"])).unwrap();
        assert_eq!(
            session.wc().unwrap().tree().tree_ids(),
            session.commit(&head).unwrap().tree().tree_ids(),
            "jj reads an edit"
        );
    }

    fn is_clean(&self, n: usize) {
        self.stands_on(n);
        assert_eq!(self.status(), "");
        assert_eq!(self.edited(), Vec::<String>::new());
        self.jj_is_clean();
    }
}

fn held(refused: Result<Brought, VcsError>) -> Vec<(String, HeldWhy)> {
    match refused.map(|_| ()).unwrap_err().why() {
        Some(crate::vcs::Why::EditsHeld(held)) => {
            held.iter().map(|h| (h.path.clone(), h.why)).collect()
        }
        other => panic!("refused for {other:?}"),
    }
}

#[test]
fn a_commit_that_changes_only_the_case_of_names_moves_their_files() {
    let repo = Repo::new(&[
        &[("dir/x", "x"), ("foo", "1"), ("keep", "k")],
        &[("Dir/x", "x"), ("Foo", "1"), ("keep", "k")],
        &[("dir/x", "y"), ("foo", "2"), ("keep", "k")],
    ]);
    repo.advance(1).unwrap();
    repo.holds(&[("Dir/x", "x"), ("Foo", "1"), ("keep", "k")]);
    repo.is_clean(1);
    repo.advance(2).unwrap();
    repo.holds(&[("dir/x", "y"), ("foo", "2"), ("keep", "k")]);
    repo.is_clean(2);
}

#[test]
fn a_file_becomes_a_directory_of_another_case_and_back() {
    let repo = Repo::new(&[&[("foo", "1")], &[("Foo/x", "2")], &[("foo", "3")]]);
    repo.advance(1).unwrap();
    repo.holds(&[("Foo/x", "2")]);
    repo.is_clean(1);
    repo.advance(2).unwrap();
    repo.holds(&[("foo", "3")]);
    repo.is_clean(2);
}

#[test]
fn a_commit_that_only_decomposes_a_name_moves_its_file() {
    let repo = Repo::new(&[&[(COMPOSED, "1")], &[(DECOMPOSED, "1")], &[(COMPOSED, "2")]]);
    for (n, name, text) in [(1, DECOMPOSED, "1"), (2, COMPOSED, "2")] {
        repo.advance(n).unwrap();
        repo.stands_on(n);
        repo.holds(&[(name, text)]);
        repo.jj_is_clean();
    }
}

#[test]
fn an_edit_of_a_file_whose_name_a_commit_changes_the_case_of_refuses_the_commit() {
    let repo = Repo::new(&[&[("foo", "1")], &[("Foo", "1")]]);
    repo.write("foo", "mine");
    assert_eq!(
        held(repo.advance(1)),
        [("foo".to_owned(), HeldWhy::EditedAndMoved)]
    );
    repo.stands_on(0);
    repo.holds(&[("foo", "mine")]);
}

#[test]
fn a_file_the_disk_spells_otherwise_is_no_deletion() {
    let first: Tree = &[(COMPOSED, "c"), ("dir/x", "x"), ("foo", "1"), ("keep", "k")];
    let repo = Repo::new(&[
        first,
        &[(COMPOSED, "c"), ("dir/x", "x"), ("foo", "1"), ("keep", "l")],
        &[(COMPOSED, "d"), ("dir/x", "y"), ("foo", "2"), ("keep", "l")],
        &[("keep", "l")],
    ]);
    if !repo.folds || !are_one(repo.tmp.path(), COMPOSED, DECOMPOSED) {
        crate::report_skip("this disk tells the spellings apart");
        return;
    }
    let respell = || {
        repo.respell(COMPOSED, DECOMPOSED);
        repo.respell("dir", "Dir");
        repo.respell("foo", "Foo");
    };
    respell();
    repo.is_clean(0);
    repo.advance(1).unwrap();
    repo.holds(&[
        (DECOMPOSED, "c"),
        ("Dir/x", "x"),
        ("Foo", "1"),
        ("keep", "l"),
    ]);
    repo.is_clean(1);
    repo.advance(2).unwrap();
    repo.holds(&[(COMPOSED, "d"), ("Dir/x", "y"), ("foo", "2"), ("keep", "l")]);
    repo.is_clean(2);
    repo.respell("foo", "FOO");
    repo.respell(COMPOSED, DECOMPOSED);
    repo.advance(3).unwrap();
    repo.holds(&[("keep", "l")]);
    repo.is_clean(3);
}

#[test]
fn a_sparse_checkout_holds_a_file_the_disk_spells_otherwise_and_none_outside_its_set() {
    let repo = Repo::new(&[
        &[("dir/in", "1"), ("foo", "1"), ("keep", "k"), ("out/x", "1")],
        &[("dir/in", "1"), ("foo", "1"), ("keep", "l"), ("out/x", "2")],
        &[("dir/in", "2"), ("foo", "2"), ("keep", "l"), ("out/x", "2")],
        &[("dir/in", "2"), ("Foo", "2"), ("keep", "l"), ("out/X", "2")],
    ]);
    git(
        &repo.dir,
        &["sparse-checkout", "set", "--no-cone", "/*", "!/out/"],
    );
    let [dir, foo] = match repo.folds {
        true => ["Dir/in", "Foo"],
        false => ["dir/in", "foo"],
    };
    if repo.folds {
        repo.respell("dir", "Dir");
        repo.respell("foo", "Foo");
    }
    let stands = |n: usize, files: Tree, outside: &str| {
        repo.holds(files);
        repo.is_clean(n);
        let marks = git(&repo.dir, &["ls-files", "-t", "out"]);
        assert_eq!(marks, format!("S {outside}"));
    };
    stands(0, &[(dir, "1"), (foo, "1"), ("keep", "k")], "out/x");
    repo.advance(1).unwrap();
    stands(1, &[(dir, "1"), (foo, "1"), ("keep", "l")], "out/x");
    repo.advance(2).unwrap();
    stands(2, &[(dir, "2"), ("foo", "2"), ("keep", "l")], "out/x");
    repo.advance(3).unwrap();
    stands(3, &[(dir, "2"), ("Foo", "2"), ("keep", "l")], "out/X");
}

#[test]
fn an_edit_of_a_file_the_disk_spells_otherwise_is_carried_and_never_overwritten() {
    let repo = Repo::new(&[
        &[("foo", "1"), ("keep", "k")],
        &[("foo", "1"), ("keep", "l")],
        &[("foo", "2"), ("keep", "l")],
    ]);
    if !repo.folds {
        crate::report_skip("this disk tells the spellings apart");
        return;
    }
    repo.respell("foo", "Foo");
    repo.write("Foo", "mine");
    repo.advance(1).unwrap();
    repo.stands_on(1);
    repo.holds(&[("Foo", "mine"), ("keep", "l")]);
    assert_eq!(repo.edited(), ["foo"]);
    assert_eq!(
        held(repo.advance(2)),
        [("foo".to_owned(), HeldWhy::EditedAndMoved)]
    );
    repo.holds(&[("Foo", "mine"), ("keep", "l")]);
}

#[test]
fn a_staged_change_of_case_stays_staged_through_a_landing() {
    let repo = Repo::new(&[
        &[("foo", "1"), ("keep", "k")],
        &[("foo", "1"), ("keep", "l")],
    ]);
    git(&repo.dir, &["mv", "foo", "Foo"]);
    repo.advance(1).unwrap();
    repo.stands_on(1);
    repo.holds(&[("Foo", "1"), ("keep", "l")]);
    assert_eq!(repo.status(), "R  foo -> Foo");
}

impl Repo {
    /// The files as they stand where `shadowed` has none of its own on a disk
    /// that folds case.
    fn holds_but(&self, shadowed: &str, files: Tree) {
        let written: Vec<_> = files
            .iter()
            .copied()
            .filter(|(path, _)| !(self.folds && *path == shadowed))
            .collect();
        self.holds(&written);
    }

    /// No edit is read, though git calls a path without a file changed.
    fn is_settled(&self, n: usize) {
        self.stands_on(n);
        assert_eq!(self.edited(), Vec::<String>::new());
        self.jj_is_clean();
        if !self.folds {
            assert_eq!(self.status(), "");
        }
    }
}

#[test]
fn of_two_paths_that_are_one_file_one_is_written_and_no_later_commit_is_refused() {
    let repo = Repo::new(&[
        &[("keep", "k")],
        &[("Foo", "upper"), ("foo", "lower"), ("keep", "k")],
        &[("Foo", "upper"), ("foo", "lower 2"), ("keep", "l")],
        &[("Foo", "upper 2"), ("foo", "lower 2"), ("keep", "l")],
        &[("foo", "lower 2"), ("keep", "l")],
        &[("Foo", "upper 3"), ("foo", "lower 2"), ("keep", "l")],
        &[("Foo", "upper 3"), ("keep", "l")],
    ]);
    repo.advance(1).unwrap();
    repo.holds_but("foo", &[("Foo", "upper"), ("foo", "lower"), ("keep", "k")]);
    repo.is_settled(1);
    repo.advance(2).unwrap();
    repo.holds_but(
        "foo",
        &[("Foo", "upper"), ("foo", "lower 2"), ("keep", "l")],
    );
    repo.is_settled(2);
    repo.advance(3).unwrap();
    repo.holds_but(
        "foo",
        &[("Foo", "upper 2"), ("foo", "lower 2"), ("keep", "l")],
    );
    repo.is_settled(3);
    repo.advance(4).unwrap();
    repo.holds(&[("foo", "lower 2"), ("keep", "l")]);
    repo.is_clean(4);
    repo.advance(5).unwrap();
    repo.holds_but(
        "Foo",
        &[("Foo", "upper 3"), ("foo", "lower 2"), ("keep", "l")],
    );
    repo.is_settled(5);
    repo.advance(6).unwrap();
    repo.holds(&[("Foo", "upper 3"), ("keep", "l")]);
    repo.is_clean(6);
}

#[test]
fn an_edit_of_the_one_file_outlives_a_commit_to_the_path_without_one() {
    let repo = Repo::new(&[
        &[("keep", "k")],
        &[("Foo", "upper"), ("foo", "lower")],
        &[("Foo", "upper"), ("foo", "lower 2")],
        &[("Foo", "upper 2"), ("foo", "lower 2")],
    ]);
    repo.advance(1).unwrap();
    repo.write("Foo", "mine");
    assert_eq!(repo.edited(), ["Foo"]);
    repo.advance(2).unwrap();
    repo.stands_on(2);
    repo.holds_but("foo", &[("Foo", "mine"), ("foo", "lower 2")]);
    assert_eq!(repo.edited(), ["Foo"]);
    assert_eq!(
        held(repo.advance(3)),
        [("Foo".to_owned(), HeldWhy::EditedAndMoved)]
    );
    repo.holds_but("foo", &[("Foo", "mine"), ("foo", "lower 2")]);
}

#[test]
fn paths_whose_directories_are_one_here_hold_the_text_of_the_one_the_disk_spells() {
    let repo = Repo::new(&[
        &[("dir/a", "a")],
        &[("Dir/p", "upper"), ("dir/a", "a"), ("dir/p", "lower")],
        &[("Dir/p", "upper 2"), ("dir/a", "a"), ("dir/p", "lower")],
    ]);
    repo.advance(1).unwrap();
    repo.holds_but(
        "Dir/p",
        &[("Dir/p", "upper"), ("dir/a", "a"), ("dir/p", "lower")],
    );
    repo.is_settled(1);
    repo.advance(2).unwrap();
    repo.holds_but(
        "Dir/p",
        &[("Dir/p", "upper 2"), ("dir/a", "a"), ("dir/p", "lower")],
    );
    repo.is_settled(2);
}

#[test]
fn a_file_added_beside_one_the_disk_spells_as_the_new_path_takes_its_place() {
    let repo = Repo::new(&[&[("foo", "lower")], &[("Foo", "upper"), ("foo", "lower")]]);
    if !repo.folds {
        crate::report_skip("this disk tells the spellings apart");
        return;
    }
    repo.respell("foo", "Foo");
    repo.advance(1).unwrap();
    repo.holds(&[("Foo", "upper")]);
    repo.is_settled(1);
}

#[test]
fn an_edit_of_a_file_the_disk_spells_as_an_added_path_holds_the_commit() {
    let repo = Repo::new(&[&[("foo", "lower")], &[("Foo", "upper"), ("foo", "lower")]]);
    if !repo.folds {
        crate::report_skip("this disk tells the spellings apart");
        return;
    }
    repo.respell("foo", "Foo");
    repo.write("Foo", "mine");
    assert_eq!(
        held(repo.advance(1)),
        [("Foo".to_owned(), HeldWhy::InTheWay)]
    );
    repo.stands_on(0);
    repo.holds(&[("Foo", "mine")]);
}

#[test]
fn a_file_and_a_directory_that_are_one_name_here_do_not_fail_the_move() {
    let repo = Repo::new(&[
        &[("keep", "k")],
        &[("Foo", "file"), ("foo/x", "inside"), ("keep", "k")],
        &[("foo/x", "inside"), ("keep", "k")],
        &[("Foo", "file 2"), ("foo/x", "inside"), ("keep", "k")],
    ]);
    repo.advance(1).unwrap();
    repo.holds_but(
        "foo/x",
        &[("Foo", "file"), ("foo/x", "inside"), ("keep", "k")],
    );
    repo.is_settled(1);
    repo.advance(2).unwrap();
    repo.holds(&[("foo/x", "inside"), ("keep", "k")]);
    repo.is_clean(2);
    repo.advance(3).unwrap();
    repo.holds_but(
        "Foo",
        &[("Foo", "file 2"), ("foo/x", "inside"), ("keep", "k")],
    );
    repo.is_settled(3);
}

#[test]
fn an_ignored_file_holds_a_move_that_goes_through_once_it_is_moved_away() {
    let ignore = (".gitignore", ".DS_Store\nbuilt\n");
    let moves: [(&str, Move); 3] = [
        ("landing", Repo::advance),
        ("switch", Repo::switch),
        ("detach", Repo::detach),
    ];
    for (case, go) in moves {
        let to: Tree = &[ignore, ("built/y", "y"), ("built/z", "z"), ("d", "a file")];
        let repo = Repo::new(&[&[ignore, ("d/x", "x")], to]);
        repo.write("d/.DS_Store", "finder");
        repo.write("built", "output");
        let in_the_way = ["built", "d/.DS_Store"];
        let refused = go(&repo, 1).map(|_| ()).unwrap_err();
        let listed = in_the_way.map(|path| format!("{path} (ignored)"));
        assert_eq!(refused.in_the_way().unwrap(), listed, "{case}");
        assert!(refused.to_string().contains(&listed.join(", ")), "{case}");
        repo.stands_on(0);
        repo.holds(&[
            ignore,
            ("built", "output"),
            ("d/.DS_Store", "finder"),
            ("d/x", "x"),
        ]);
        for (n, path) in in_the_way.iter().enumerate() {
            let away = repo.tmp.path().join(format!("away-{n}"));
            std::fs::rename(repo.dir.join(path), away).unwrap();
        }
        go(&repo, 1).unwrap();
        repo.holds(to);
        repo.is_clean(1);
    }
}

#[test]
fn a_repository_in_the_way_is_named_as_one_and_stays() {
    let repo = Repo::new(&[
        &[(".gitignore", "inner/\n")],
        &[(".gitignore", "inner/\n"), ("inner", "a file")],
    ]);
    let inner = repo.dir.join("inner");
    std::fs::create_dir(&inner).unwrap();
    git(&inner, &["init", "-q"]);
    std::fs::write(inner.join("work"), "w").unwrap();
    assert_eq!(
        held(repo.advance(1)),
        [("inner".to_owned(), HeldWhy::IgnoredInTheWay)]
    );
    assert!(inner.join(".git/HEAD").exists());
}

#[test]
fn an_ignored_file_is_held_where_the_branch_moved_under_the_checkout() {
    let repo = Repo::new(&[
        &[(".gitignore", "built\n")],
        &[(".gitignore", "built\n"), ("built", "committed")],
    ]);
    repo.write("built", "output");
    let refused = repo.refresh(1);
    assert_eq!(
        held(refused),
        [("built".to_owned(), HeldWhy::IgnoredInTheWay)]
    );
    assert_eq!(
        std::fs::read_to_string(repo.dir.join("built")).unwrap(),
        "output"
    );
}

#[test]
fn nothing_behind_a_tracked_link_is_in_the_way() {
    let repo = Repo::new(&[&[("d", "->../outside")], &[("d/x", "inside")]]);
    let outside = repo.tmp.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("x"), "not ours").unwrap();
    repo.advance(1).unwrap();
    repo.holds(&[("d/x", "inside")]);
    repo.is_clean(1);
    assert_eq!(
        std::fs::read_to_string(outside.join("x")).unwrap(),
        "not ours"
    );
}

#[test]
fn an_untracked_file_whose_name_differs_in_case_is_in_the_way_only_where_it_is_the_file() {
    let repo = Repo::new(&[&[("keep", "k")], &[("foo", "theirs"), ("keep", "k")]]);
    repo.write("Foo", "mine");
    match repo.folds {
        true => {
            assert_eq!(
                held(repo.advance(1)),
                [("Foo".to_owned(), HeldWhy::InTheWay)]
            );
            repo.holds(&[("Foo", "mine"), ("keep", "k")]);
        }
        false => {
            repo.advance(1).unwrap();
            repo.holds(&[("Foo", "mine"), ("foo", "theirs"), ("keep", "k")]);
        }
    }
}

#[cfg(unix)]
#[test]
fn without_file_modes_a_bit_on_disk_is_no_edit_and_a_commits_bit_is_written() {
    use std::os::unix::fs::PermissionsExt as _;
    let repo = Repo::configured(
        &[("core.fileMode", "false")],
        &[
            &[("plain", "p"), ("run", "x:1")],
            &[("new", "x:n"), ("plain", "p2"), ("run", "x:2")],
            &[("new", "x:n"), ("run", "x:2")],
        ],
    );
    let chmod = |path: &str, bits| {
        let mode = std::fs::Permissions::from_mode(bits);
        std::fs::set_permissions(repo.dir.join(path), mode).unwrap();
    };
    let runs = |path: &str| {
        let meta = std::fs::metadata(repo.dir.join(path)).unwrap();
        meta.permissions().mode() & 0o100 != 0
    };
    chmod("plain", 0o755);
    chmod("run", 0o644);
    repo.is_clean(0);
    repo.advance(1).unwrap();
    repo.is_clean(1);
    assert!(runs("new") && runs("run") && !runs("plain"));
    chmod("plain", 0o755);
    repo.advance(2).unwrap();
    repo.holds(&[("new", "n"), ("run", "2")]);
    repo.is_clean(2);
}

#[test]
fn a_commit_holding_a_name_of_gits_or_jjs_own_is_refused_before_anything_moves() {
    let jjs = [".jj/x", ".jJ/x", "sub/.JJ/x", ".j\u{200c}j/x", ".jj"];
    let gits = [".GIT/x", "sub/.Git/x", "GIT~1/x"];
    let gits_on_macos = [".g\u{200c}it/x"];
    let gits_here = gits_on_macos.iter().filter(|_| cfg!(target_os = "macos"));
    for name in jjs.iter().chain(&gits).chain(gits_here).copied() {
        let repo = Repo::new(&[&[("a", "1")], &[("a", "2"), (name, "planted")]]);
        repo.jj_is_clean();
        let refused = repo.advance(1).map(|_| ()).unwrap_err();
        let said = format!("{refused:#}");
        assert!(said.contains(repo.commits[1].as_str()), "{name}: {said}");
        let git_takes_it = said.contains("the git engine handles it");
        assert_eq!(git_takes_it, jjs.contains(&name), "{name}: {said}");
        repo.holds(&[("a", "1")]);
        repo.is_clean(0);
    }
}

#[test]
fn a_name_of_jjs_own_that_head_holds_and_the_index_does_not_is_refused_too() {
    let name = "sub/.JJ/x";
    let repo = Repo::new(&[&[("a", "1"), (name, "p")], &[("a", "2"), (name, "p")]]);
    git(&repo.dir, &["rm", "-q", name]);
    let refused = repo.advance(1).map(|_| ()).unwrap_err();
    let said = format!("{refused:#}");
    assert!(said.contains(repo.commits[1].as_str()), "{said}");
    assert!(said.contains("the git engine handles it"), "{said}");
    repo.holds(&[("a", "1")]);
    repo.stands_on(0);
}

#[test]
fn a_repository_that_tracks_a_name_of_jjs_own_is_refused_at_open() {
    for name in [".jj/x", "sub/.JJ/x"] {
        let repo = Repo::new(&[&[("a", "1")]]);
        let blob = git(&repo.dir, &["rev-parse", "HEAD:a"]);
        let entry = format!("100644,{blob},{name}");
        git(&repo.dir, &["update-index", "--add", "--cacheinfo", &entry]);
        let refused = JjVcs.open(&repo.dir).map(|_| ()).unwrap_err();
        assert!(format!("{refused:#}").contains(name), "{refused:#}");
        assert!(!repo.dir.join(".jj").exists());
    }
}

#[test]
fn a_branch_that_moved_under_the_checkout_brings_changes_of_case_and_shared_files_along() {
    let trees: [Tree; 2] = [
        &[
            ("foo", "1"),
            ("keep", "k"),
            ("Pair", "upper"),
            ("pair", "lower"),
        ],
        &[
            ("Foo", "2"),
            ("keep", "l"),
            ("Pair", "upper"),
            ("pair", "lower 2"),
        ],
    ];
    for edits in [EditsPolicy::Refuse, EditsPolicy::Carry] {
        let repo = Repo::new(&[&[("keep", "k")], trees[0], trees[1]]);
        repo.advance(1).unwrap();
        repo.is_settled(1);
        repo.refresh_with(2, edits).unwrap();
        repo.holds_but("pair", trees[1]);
        repo.is_settled(2);
    }
}

#[test]
fn edits_carried_over_a_move_leave_the_file_two_paths_share_to_the_one_it_is() {
    let repo = Repo::new(&[
        &[("keep", "k")],
        &[
            ("Pair", "upper"),
            ("foo", "1"),
            ("keep", "k"),
            ("pair", "lower"),
        ],
        &[
            ("Foo", "1"),
            ("Pair", "upper"),
            ("keep", "k"),
            ("pair", "lower 2"),
            ("z", "z"),
        ],
        &[("Foo", "1"), ("Pair", "upper"), ("keep", "k"), ("z", "z")],
    ]);
    repo.advance(1).unwrap();
    repo.write("keep", "mine");
    repo.refresh_with(2, EditsPolicy::Carry).unwrap();
    repo.holds_but(
        "pair",
        &[
            ("Foo", "1"),
            ("Pair", "upper"),
            ("keep", "mine"),
            ("pair", "lower 2"),
            ("z", "z"),
        ],
    );
    assert_eq!(repo.edited(), ["keep"]);
    repo.refresh_with(3, EditsPolicy::Carry).unwrap();
    repo.holds(&[
        ("Foo", "1"),
        ("Pair", "upper"),
        ("keep", "mine"),
        ("z", "z"),
    ]);
    assert_eq!(repo.edited(), ["keep"]);
}

#[test]
fn an_abort_over_a_change_of_case_keeps_no_restore_point() {
    let repo = Repo::new(&[&[("foo", "1")], &[("Foo", "1")]]);
    let op = SavepointKey::Op(OpId::new_now());
    let checkout = JjVcs.open(&repo.dir).unwrap();
    let seen = checkout.view().unwrap();
    let filing = SavepointFiling::Checkout {
        dir: repo.dir.clone(),
        on: seen.on,
        standing: seen.standing,
    };
    checkout.store().file_savepoints(&op, &[filing]).unwrap();
    repo.advance(1).unwrap();
    let checkout = JjVcs.open(&repo.dir).unwrap();
    let target = RestoreTarget {
        what: RestoreWhat::Checkout {
            checkout: checkout.clone(),
            seen: Box::new(checkout.view().unwrap()),
            left: None,
        },
        key: op,
        wrote: vec![repo.commits[1].clone()],
        own_stop: None,
    };
    let plan = checkout.store().plan_restore(vec![target]).unwrap();
    checkout
        .store()
        .restore(plan, &RestoreConsent::default())
        .unwrap();
    repo.holds(&[("foo", "1")]);
    repo.is_clean(0);
    let kept = git(
        &repo.dir,
        &["for-each-ref", "--format=%(refname)", "refs/rwv/backup"],
    );
    assert!(!kept.contains("working-copy"), "{kept}");
}

#[test]
fn a_verb_that_only_reads_asks_the_disk_for_names_and_writes_nothing() {
    fn every_file(dir: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let at = entry.unwrap().path();
            match at.symlink_metadata().unwrap().is_dir() {
                true => every_file(&at, found),
                false => drop(found.insert(at.clone(), std::fs::read(at).unwrap())),
            }
        }
    }
    let ignore = (".gitignore", "built\n");
    let repo = Repo::new(&[
        &[ignore, ("keep", "k")],
        &[
            ignore,
            ("Pair", "upper"),
            ("foo", "1"),
            ("keep", "k"),
            ("pair", "lower"),
        ],
        &[
            ignore,
            ("Foo", "1"),
            ("built", "b"),
            ("keep", "k"),
            ("new", "n"),
        ],
    ]);
    repo.advance(1).unwrap();
    if repo.folds {
        repo.respell("foo", "Foo");
    }
    repo.write("built", "mine");
    repo.write("New", "mine");
    let read = || {
        let mut found = BTreeMap::new();
        every_file(repo.tmp.path(), &mut found);
        found
    };
    let before = read();
    crate::engine::set_access(crate::engine::Access::Reads);
    let checkout = JjVcs.open(&repo.dir).unwrap();
    let seen = checkout.view().unwrap();
    assert!(seen.edits.iter().all(|e| e.kind == EditKind::Untracked));
    let to = BringTo::Advance {
        to: repo.commits[2].clone(),
        warrant: MoveWarrant::FastForward,
    };
    let held = checkout.plan_bring(&seen, to).unwrap().held;
    let held: Vec<&str> = held.iter().map(|h| h.path.as_str()).collect();
    match repo.folds {
        true => assert_eq!(held, ["New", "built"]),
        false => assert_eq!(held, ["built"]),
    }
    assert!(before == read(), "a verb that only reads wrote a file");
}

/// What jj's commit of the files holds at `path`, read anew.
fn in_jj(repo: &Repo, path: &str) -> Option<TreeValue> {
    let session = Session::open(&repo.dir).unwrap();
    let at = RepoPathBuf::from_internal_string(path).unwrap();
    let held = session.wc().unwrap().tree().path_value(&at).block_on();
    held.unwrap().into_resolved().unwrap()
}

#[test]
fn a_file_with_a_directory_in_its_place_is_deleted_and_the_directory_is_kept() {
    let trees: [Tree; 3] = [
        &[("a", "1"), ("keep", "k")],
        &[("a", "2"), ("keep", "k")],
        &[("keep", "k")],
    ];
    let holding = [None, Some("mine"), Some("own.log")];
    for (name, inside) in ["a", "A"].into_iter().flat_map(|n| holding.map(|i| (n, i))) {
        let case = format!("{name}/ holding {inside:?}");
        let replaced = || {
            let repo = Repo::new(&trees);
            std::fs::write(repo.dir.join(".git/info/exclude"), "*.log\n").unwrap();
            std::fs::remove_file(repo.dir.join("a")).unwrap();
            std::fs::create_dir(repo.dir.join(name)).unwrap();
            if let Some(file) = inside {
                repo.write(&format!("{name}/{file}"), "mine");
            }
            repo
        };
        let repo = replaced();
        let stands = repo.disk();
        assert_eq!(
            in_jj(&repo, "a"),
            None,
            "{case}: jj does not read the deletion"
        );
        assert_eq!(repo.edited(), ["a"], "{case}");
        for n in [1, 2] {
            let held = held(repo.advance(n));
            assert!(held.iter().any(|(path, _)| path == "a"), "{case}: {held:?}");
            assert!(repo.dir.join(name).is_dir(), "{case}");
            assert_eq!(repo.disk(), stands, "{case}");
            repo.stands_on(0);
        }
        for (n, edits) in [1, 2]
            .into_iter()
            .flat_map(|n| [(n, EditsPolicy::Carry), (n, EditsPolicy::SetAside)])
        {
            let repo = replaced();
            let went = repo.refresh_with(n, edits);
            let kept = repo.disk().iter().any(|(_, text)| text == "mine");
            assert_eq!(kept, inside.is_some(), "{case}, to {n}: {went:?}");
        }
    }
}

#[test]
fn two_paths_that_may_be_one_file_are_both_deleted_where_a_directory_stands() {
    let repo = Repo::new(&[&[("A", "1"), ("a", "2"), ("keep", "k")]]);
    for name in ["A", "a"] {
        let _ = std::fs::remove_file(repo.dir.join(name));
    }
    std::fs::create_dir(repo.dir.join("a")).unwrap();
    repo.write("a/mine", "mine");
    assert_eq!(repo.edited(), ["A", "a"]);
    assert_eq!((in_jj(&repo, "A"), in_jj(&repo, "a")), (None, None));
}

#[test]
fn a_repository_without_a_commit_in_place_of_a_file_is_the_files_deletion() {
    let repo = Repo::new(&[&[("a", "1"), ("keep", "k")]]);
    let at = repo.dir.join("a");
    std::fs::remove_file(&at).unwrap();
    std::fs::create_dir(&at).unwrap();
    git(&at, &["init", "-q"]);
    repo.write("a/mine", "mine");
    assert_eq!(repo.edited(), ["a"]);
    assert_eq!(in_jj(&repo, "a"), None);
}

const TOLD_NOT_TO_ASK: [(&str, &str); 2] = [("core.fileMode", "false"), ("core.symlinks", "false")];

fn drop_the_bit(repo: &Repo, path: &str) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::Permissions::from_mode(0o644);
        std::fs::set_permissions(repo.dir.join(path), mode).unwrap();
    }
    #[cfg(not(unix))]
    let _ = (repo, path);
}

#[test]
fn a_commit_of_an_edited_script_and_link_keeps_the_modes_the_disk_does_not_tell() {
    let paths = || vec!["link".to_owned(), "run".to_owned()];
    for (what, added) in [
        (CommitWhat::AllEdits, false),
        (CommitWhat::Paths(paths()), true),
    ] {
        let repo = Repo::configured(
            &TOLD_NOT_TO_ASK,
            &[&[("keep", "k"), ("link", "->keep"), ("run", "x:1")]],
        );
        let link = repo.dir.join("link");
        assert!(link.symlink_metadata().unwrap().is_file());
        repo.is_clean(0);
        repo.write("link", "run");
        repo.write("run", "2");
        drop_the_bit(&repo, "run");
        assert_eq!(repo.edited(), ["link", "run"]);
        let (jjs_link, jjs_run) = (in_jj(&repo, "link"), in_jj(&repo, "run"));
        assert!(
            matches!(jjs_link, Some(TreeValue::Symlink(_))),
            "{jjs_link:?}"
        );
        let executable = matches!(
            jjs_run,
            Some(TreeValue::File {
                executable: true,
                ..
            })
        );
        assert!(executable, "{jjs_run:?}");
        let checkout = JjVcs.open(&repo.dir).unwrap();
        if added {
            checkout.stage(Staging::Add(&["link", "run"])).unwrap();
        }
        let seen = checkout.view().unwrap();
        checkout
            .commit(&seen, what.clone(), "edits", &[], None)
            .unwrap();
        let tree = git(&repo.dir, &["ls-tree", "-r", "HEAD"]);
        let modes: Vec<_> = tree.lines().map(|line| &line[..6]).collect();
        assert_eq!(modes, ["100644", "120000", "100755"], "{what:?}: {tree}");
        assert_eq!(git(&repo.dir, &["show", "HEAD:link"]), "run");
        assert_eq!(git(&repo.dir, &["show", "HEAD:run"]), "2");
        repo.jj_is_clean();
        if added {
            assert_eq!(repo.status(), "");
            assert_eq!(repo.edited(), Vec::<String>::new());
        }
    }
}

#[test]
fn a_script_and_a_link_resolved_after_a_conflict_keep_their_modes() {
    let repo = Repo::configured(&TOLD_NOT_TO_ASK, &[&[("link", "->1"), ("run", "x:1")]]);
    let edited = |text: &str| {
        repo.write("link", text);
        repo.write("run", text);
        git(&repo.dir, &["commit", "-q", "-a", "-m", text]);
    };
    git(&repo.dir, &["checkout", "-q", "-b", "theirs"]);
    edited("theirs");
    git(&repo.dir, &["checkout", "-q", "main"]);
    edited("ours");
    let merge = git_command_in_test()
        .args(["merge", "-q", "theirs"])
        .current_dir(&repo.dir)
        .output()
        .unwrap();
    assert!(!merge.status.success());
    repo.write("link", "both");
    repo.write("run", "both");
    drop_the_bit(&repo, "run");
    let checkout = JjVcs.open(&repo.dir).unwrap();
    checkout.stage(Staging::Add(&["link", "run"])).unwrap();
    let staged = git(&repo.dir, &["ls-files", "-s"]);
    let modes: Vec<_> = staged.lines().map(|line| &line[..6]).collect();
    assert_eq!(modes, ["120000", "100755"], "{staged}");
}

fn bring_in(part: &serde_json::Value) {
    let text = |name: &str| part[name].as_str().unwrap();
    let to = BringTo::Advance {
        to: CommitId::parse(text("to")).unwrap(),
        warrant: MoveWarrant::FastForward,
    };
    let checkout = JjVcs.open(Path::new(text("dir"))).unwrap();
    let plan = checkout.plan_bring(&checkout.view().unwrap(), to).unwrap();
    checkout.bring(plan, None).unwrap();
}

#[test]
fn a_move_killed_between_its_writes_is_put_back_with_the_old_spelling() {
    if let Some(part) = part() {
        return bring_in(&part);
    }
    let test =
        "jj::names_tests::a_move_killed_between_its_writes_is_put_back_with_the_old_spelling";
    let (composed, decomposed) = (COMPOSED, DECOMPOSED);
    let keep = ("keep", "k");
    let cases: [(&str, Tree, Tree); 9] = [
        ("a new case", &[("foo", "1"), keep], &[("Foo", "1"), keep]),
        (
            "a new case and text",
            &[("foo", "1"), keep],
            &[("Foo", "2"), keep],
        ),
        (
            "a directory's case",
            &[("dir/x", "x"), ("dir/y", "y"), keep],
            &[("Dir/x", "x"), ("Dir/y", "y"), keep],
        ),
        (
            "another normalization",
            &[(composed, "1"), keep],
            &[(decomposed, "1"), keep],
        ),
        (
            "a file where a directory was",
            &[("foo/x", "x"), keep],
            &[("Foo", "1"), keep],
        ),
        (
            "a name beside its twin, of one text",
            &[("foo", "1"), keep],
            &[("Foo", "1"), ("foo", "1"), keep],
        ),
        (
            "a name beside its twin, of its own text",
            &[("foo", "1"), keep],
            &[("Foo", "2"), ("foo", "1"), keep],
        ),
        (
            "two names of one file",
            &[keep],
            &[("Foo", "1"), ("foo", "2"), keep],
        ),
        (
            "two names of one file, gone",
            &[("Foo", "1"), ("foo", "1"), keep],
            &[keep],
        ),
    ];
    let mut parted = 0;
    for (case, from, to) in cases {
        for step in [
            "store-noted",
            "store-files-parted",
            "store-files-parted#2",
            "store-files",
            "store-recorded",
        ] {
            let case = format!("{case}, killed at {step}");
            let repo = Repo::new(&[from, to]);
            drop(Session::open(&repo.dir).unwrap());
            let before = (repo.disk(), repo.status());
            let part = serde_json::json!({"dir": repo.dir, "to": repo.commits[1].as_str()});
            if !comes_to(step, test, &part) {
                assert!(step.contains("parted"), "{case}: it is not killed");
                continue;
            }
            parted += usize::from(step.contains("parted"));
            drop(Session::open(&repo.dir).unwrap());
            assert_eq!((repo.disk(), repo.status()), before, "{case}");
            repo.stands_on(0);
            assert_eq!(repo.edited(), Vec::<String>::new(), "{case}");

            repo.advance(1).unwrap();
            let whole = Repo::new(&[from, to]);
            whole.advance(1).unwrap();
            assert_eq!(repo.disk(), whole.disk(), "{case}, and moved again");
        }
    }
    assert_eq!(parted > 0, are_one_here(), "a kill came between two writes");
}

fn are_one_here() -> bool {
    are_one(crate::tempdir().unwrap().path(), "name", "NAME")
}
