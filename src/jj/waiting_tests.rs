use super::engine::Session;
use super::jj_vcs;
use super::moved_elsewhere_tests::jj_command::{commit_at, jj, jj_with_edits, jj_workspace};
use super::moved_elsewhere_tests::{git, numbered, read, write};
use super::present::second_opinion::First;
use super::waiting::{self, Copied, NotTaken, Taken, Waiting, Word};
use super::write_tests::{killed_at, meanwhile, part, STEPS};
use crate::git::shared::RwvRef;
use crate::vcs::{CommitId, LeaveBlock, LeaveHeld, RawRefName, VcsError};
use jj_lib::commit::Commit;
use jj_lib::object_id::ObjectId as _;
use jj_lib::repo::{MutableRepo, Repo as _};
use jj_lib::rewrite::{merge_commit_trees, rebase_commit};
use pollster::FutureExt as _;
use std::path::{Path, PathBuf};

type Files<'a> = &'a [(&'a str, Option<&'a [u8]>)];

/// The home checkout on `main` and `dir`, a linked one on `topic`, whose
/// commits are copied onto `main` with nothing written that shows them.
struct Seat {
    _root: tempfile::TempDir,
    home: PathBuf,
    dir: PathBuf,
    /// The same store and branch for git's own rebase.
    twin: PathBuf,
    copied: Copied,
}

fn commit(dir: &Path, files: Files<'_>, message: &str) {
    for (path, content) in files {
        let at = dir.join(path);
        match content {
            Some(content) => std::fs::write(at, content).unwrap(),
            None => std::fs::remove_file(at).unwrap(),
        }
    }
    git(dir, &["add", "-A", "."]);
    let author = "--author=Another <another@example.com>";
    git(dir, &["commit", "-q", author, "-m", message]);
}

fn reset(dir: &Path, to: &str) {
    git(dir, &["reset", "-q", "--hard", to]);
}

fn held_for_waits(home: &Path) -> String {
    let refs = ["for-each-ref", "--format=%(refname) %(objectname)"];
    git(home, &[refs[0], refs[1], RwvRef::Waits.namespace()])
}

fn ids(dir: &Path, range: &str) -> Vec<String> {
    let found = git(dir, &["rev-list", "--reverse", "--first-parent", range]);
    found.lines().map(str::to_owned).collect()
}

fn id(hex: &str) -> CommitId {
    CommitId::parse(hex).unwrap()
}

/// What a rebase of `topic` onto `main` makes, the copies in conflict too.
fn copies(dir: &Path, main: &str) -> Copied {
    let was = git(dir, &["rev-parse", "topic"]);
    let repo = jj_workspace(dir).load_at_head().block_on().unwrap();
    let mut tx = repo.start_transaction();
    let mut at = git(dir, &["rev-parse", main]);
    let onto = id(&at);
    let mut copies = Vec::new();
    for old in ids(dir, &format!("{main}..{was}")) {
        let moved = commit_at(tx.repo(), &old);
        let below = commit_at(tx.repo(), &at).id().clone();
        let copy = rebase_commit(tx.repo_mut(), moved, vec![below]);
        at = copy.block_on().unwrap().id().hex();
        copies.push((id(&old), Some(id(&at))));
    }
    Copied {
        branch: RawRefName::new("topic"),
        was: id(&was),
        onto,
        tip: id(&at),
        copies,
    }
}

impl Seat {
    fn new(base: Files<'_>, ahead: Files<'_>, topic: &[(&str, Files<'_>)]) -> Self {
        let root = crate::tempdir().unwrap();
        let top = crate::path_spelling::resolve(root.path()).unwrap();
        let (home, dir, twin) = (top.join("home"), top.join("side"), top.join("twin"));
        std::fs::create_dir(&home).unwrap();
        git(&home, &["init", "-q", "-b", "main"]);
        crate::git::LineEndings::Verbatim.pin(&home);
        commit(&home, base, "base");
        git(&home, &["branch", "topic"]);
        commit(&home, ahead, "ahead");
        let at = dir.to_str().unwrap();
        git(&home, &["worktree", "add", "-q", at, "topic"]);
        for (message, files) in topic {
            commit(&dir, files, message);
        }
        let from = home.to_str().unwrap();
        let clone = &["clone", "-q", "-b", "topic", from, "twin"][..];
        git(
            &top,
            &[clone, &crate::git::LineEndings::VERBATIM_CLONE].concat(),
        );
        drop(Session::open(&home).unwrap());
        drop(Session::open(&dir).unwrap());
        let copied = copies(&dir, "main");
        Self {
            _root: root,
            home,
            dir,
            twin,
            copied,
        }
    }

    /// Four commits, of which "one" and "three" conflict, in `f` and in `g`.
    fn four() -> Self {
        let text = numbered("1", "9");
        let (one, three) = (numbered("one", "9"), numbered("1", "three"));
        let (ahead_f, ahead_g) = (numbered("main", "9"), numbered("1", "main"));
        Self::new(
            &[
                ("f", Some(text.as_bytes())),
                ("g", Some(text.as_bytes())),
                ("k", Some(b"k\n")),
            ],
            &[
                ("f", Some(ahead_f.as_bytes())),
                ("g", Some(ahead_g.as_bytes())),
            ],
            &[
                ("one", &[("f", Some(one.as_bytes()))]),
                ("two\n\nwith a body", &[("two", Some(b"two\n"))]),
                ("three", &[("g", Some(three.as_bytes()))]),
                ("four", &[("four", Some(b"four\n"))]),
            ],
        )
    }

    /// One commit that conflicts at `f` with these contents.
    fn at_f(base: Option<&[u8]>, ahead: Option<&[u8]>, topic: Option<&[u8]>) -> Self {
        let base: Vec<_> = base.iter().map(|text| ("f", Some(*text))).collect();
        let mut with_k = vec![("k", Some(b"k\n".as_slice()))];
        with_k.extend(base);
        Self::new(&with_k, &[("f", ahead)], &[("one", &[("f", topic)])])
    }

    fn put(&self) -> Waiting {
        waiting::put(&self.dir, self.copied.clone()).unwrap()
    }

    fn waits() -> Self {
        let seat = Self::four();
        seat.put();
        seat
    }

    fn take(&self) -> Taken {
        waiting::take(&self.dir, first(), Word::default()).unwrap()
    }

    fn take_resolved(&self) -> Taken {
        let word = Word { resolved: true };
        waiting::take(&self.dir, first(), word).unwrap()
    }

    /// What is refused, which writes nothing a person sees.
    fn not_taken(&self) -> NotTaken {
        let before = self.state();
        let Taken::Not(why) = self.take() else {
            panic!("it was taken")
        };
        assert_eq!(self.state(), before, "{why}");
        why
    }

    fn state(&self) -> Vec<String> {
        let show = |args: &[&str]| git(&self.dir, args);
        let mut found = vec![
            show(&["for-each-ref", "refs/heads"]),
            held_for_waits(&self.dir),
            show(&["rev-parse", "HEAD"]),
            show(&["ls-files", "--stage"]),
            show(&["status", "--porcelain"]),
        ];
        for entry in std::fs::read_dir(&self.dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                found.push(format!("{path:?} {:?}", std::fs::read(&path).unwrap()));
            }
        }
        found.sort();
        found
    }

    fn copy(&self, n: usize) -> &str {
        self.copied.copies[n].1.as_ref().unwrap().as_str()
    }

    fn private(&self) -> PathBuf {
        PathBuf::from(git(&self.dir, &["rev-parse", "--absolute-git-dir"]))
    }

    fn resolve(&self, file: &str, text: &str) {
        write(&self.dir, file, text);
        git(&self.dir, &["add", file]);
    }

    /// The checkout waits at the copy `n`, whose conflict is at `path`, in
    /// git's words and in jj's.
    fn assert_waits_at(&self, n: usize, path: &str) {
        let waiting = waiting::read(&self.private()).unwrap().expect("it waits");
        let at = commit_at(self.repo().as_ref(), waiting.at.as_str());
        let below = at.parent_ids()[0].hex();
        assert_eq!(waiting.at, *waiting.copied.copies[n].1.as_ref().unwrap());
        assert_eq!(git(&self.dir, &["rev-parse", "HEAD"]), below);
        assert_eq!(
            git(&self.dir, &["branch", "--show-current"]),
            "",
            "HEAD is on a branch"
        );
        assert_eq!(
            git(&self.dir, &["rev-parse", "topic"]),
            self.copied.was.as_str()
        );
        assert_eq!(
            git(&self.dir, &["diff", "--name-only", "--diff-filter=U"]),
            path
        );
        let message = read(&self.private(), "MERGE_MSG");
        assert_eq!(message, at.description());
        assert_eq!(
            held_for_waits(&self.home),
            format!("{}side {}", RwvRef::Waits.prefix(), waiting.copied.tip)
        );
        assert!(!self.private().join("rebase-merge").exists());
        assert_eq!(self.wc().change_id(), at.change_id());
        assert_eq!(self.wc().parent_ids(), at.parent_ids());
        self.assert_no_conflict_in_git();
    }

    fn assert_waits_no_more(&self) {
        assert!(waiting::read(&self.private()).unwrap().is_none());
        assert_eq!(held_for_waits(&self.home), "");
        assert!(!self.private().join("MERGE_MSG").exists());
        assert_eq!(git(&self.dir, &["branch", "--show-current"]), "topic");
        self.assert_no_conflict_in_git();
        let repo = self.repo();
        let heads = repo.view().heads();
        let mut shown: Vec<String> = heads.iter().map(|id| id.hex()).collect();
        let copies = repo.view().wc_commit_ids().values();
        let mut copies: Vec<String> = copies.map(|id| id.hex()).collect();
        shown.sort();
        copies.sort();
        assert_eq!(shown, copies, "jj's log lists more than the checkouts");
    }

    /// No branch and no HEAD is at a commit jj holds in conflict.
    fn assert_no_conflict_in_git(&self) {
        let mut shown = vec![
            git(&self.home, &["rev-parse", "HEAD"]),
            git(&self.dir, &["rev-parse", "HEAD"]),
        ];
        let branches = ["for-each-ref", "--format=%(objectname)", "refs/heads"];
        shown.extend(git(&self.home, &branches).lines().map(str::to_owned));
        for id in shown {
            for held in ids(&self.home, &id) {
                assert!(!commit_at(self.repo().as_ref(), &held).has_conflict());
            }
        }
    }

    fn repo(&self) -> std::sync::Arc<jj_lib::repo::ReadonlyRepo> {
        jj_workspace(&self.dir).load_at_head().block_on().unwrap()
    }

    fn wc(&self) -> Commit {
        let repo = self.repo();
        let name = jj_workspace(&self.dir).workspace_name().to_owned();
        let id = repo.view().get_wc_commit_id(&name).unwrap().clone();
        repo.store().get_commit(&id).unwrap()
    }

    /// Each commit of `topic` above `main` is, but for its id, what git's own
    /// rebase makes with `fixes` for the conflicts in turn.
    fn assert_as_git_rebases(&self, fixes: &[(&str, &str)]) {
        let run = |args: &[&str]| {
            crate::test_env::command("git")
                .args(args)
                .env("GIT_EDITOR", "true")
                .current_dir(&self.twin)
                .output()
                .unwrap()
        };
        let mut out = run(&["rebase", &git(&self.home, &["rev-parse", "main"])]);
        for (file, text) in fixes {
            assert!(!out.status.success(), "git stopped at too few");
            write(&self.twin, file, text);
            git(&self.twin, &["add", file]);
            out = run(&["rebase", "--continue"]);
        }
        assert!(out.status.success(), "{out:?}");
        assert_eq!(log(&self.dir), log(&self.twin));
        assert_eq!(git(&self.dir, &["status", "--porcelain"]), "");
    }

    /// The change of each copy that is left is the change it was made as.
    fn assert_same_changes(&self, copied: &Copied) {
        let repo = self.repo();
        for (old, new) in &copied.copies {
            if let Some(new) = new {
                let change = |id: &CommitId| commit_at(repo.as_ref(), id.as_str());
                assert_eq!(change(old).change_id(), change(new).change_id());
            }
        }
    }
}

fn log(dir: &Path) -> String {
    git(dir, &["log", "--format=%T %an %ae %ad %B", "topic"])
}

fn first() -> First {
    First {
        side_kept: Box::new(|_| None),
        members: None,
    }
}

fn assert_not_taken(taken: Taken, expected: &NotTaken) {
    match taken {
        Taken::Not(why) => assert_eq!(why, *expected),
        other => panic!("{other:?}"),
    }
}

fn done(taken: Taken) -> Copied {
    match taken {
        Taken::Done(copied, None) => copied,
        other => panic!("{other:?}"),
    }
}

fn waits(taken: Taken) -> Waiting {
    match taken {
        Taken::Waits(now, None) => now,
        other => panic!("{other:?}"),
    }
}

fn wc_of(dir: &Path, repo: &MutableRepo) -> Commit {
    let name = jj_workspace(dir).workspace_name().to_owned();
    let id = repo.view().get_wc_commit_id(&name).unwrap().clone();
    repo.store().get_commit(&id).unwrap()
}

/// `jj new`.
fn jj_new(dir: &Path) {
    let name = jj_workspace(dir).workspace_name().to_owned();
    jj_with_edits(dir, |repo| {
        let at = wc_of(dir, repo);
        repo.check_out(name, &at).block_on().unwrap();
    });
}

/// `jj squash`.
fn jj_squash(dir: &Path) {
    jj_with_edits(dir, |repo| {
        let files = wc_of(dir, repo);
        let into = files.parents().block_on().unwrap().remove(0);
        let into = repo.rewrite_commit(&into).block_on().set_tree(files.tree());
        into.write().block_on().unwrap();
        repo.record_abandoned_commit(&files);
    });
}

const F: &str = "main and one\n2\n3\n4\n5\n6\n7\n8\n9\n";
const G: &str = "1\n2\n3\n4\n5\n6\n7\n8\nmain and three\n";
const FIXES: [(&str, &str); 2] = [("f", F), ("g", G)];

#[test]
fn a_checkout_waits_at_the_first_copy_in_conflict_and_its_branch_stays() {
    let seat = Seat::four();
    let waiting = seat.put();
    assert_eq!(waiting.at.as_str(), seat.copy(0));
    seat.assert_waits_at(0, "f");
    let holders =
        super::store::holders(&super::gix_at(&seat.home).unwrap(), &waiting.copied.branch);
    assert_eq!(holders.unwrap(), std::slice::from_ref(&seat.dir));
    assert_eq!(git(&seat.dir, &["status", "--porcelain"]), "UU f");
    assert!(read(&seat.dir, "f").contains("<<<<<<<"));
}

#[test]
fn a_file_added_to_gits_index_becomes_the_commit_and_the_next_conflict_shows() {
    let seat = Seat::waits();
    seat.resolve("f", F);
    let now = waits(seat.take());
    seat.assert_waits_at(2, "g");
    assert_eq!(read(&seat.dir, "f"), F);
    assert_eq!(read(&seat.dir, "two"), "two\n");
    assert_eq!(now.copied.was, seat.copied.was);

    seat.resolve("g", G);
    let copied = done(seat.take());
    seat.assert_waits_no_more();
    seat.assert_as_git_rebases(&FIXES);
    seat.assert_same_changes(&copied);
    assert_eq!(git(&seat.dir, &["rev-parse", "topic"]), copied.tip.as_str());
}

#[test]
fn a_commit_made_with_git_stands_in_the_conflicts_place_as_the_same_change() {
    let seat = Seat::waits();
    for (file, text) in FIXES {
        seat.resolve(file, text);
        git(&seat.dir, &["commit", "-q", "--no-edit"]);
        match seat.take() {
            Taken::Waits(..) => {}
            other => {
                let copied = done(other);
                seat.assert_same_changes(&copied);
            }
        }
    }
    seat.assert_waits_no_more();
    seat.assert_as_git_rebases(&FIXES);
}

#[test]
fn several_commits_made_with_git_stand_as_they_are() {
    let seat = Seat::waits();
    seat.resolve("f", F);
    git(&seat.dir, &["commit", "-q", "-m", "first half"]);
    let half = git(&seat.dir, &["rev-parse", "HEAD"]);
    seat.resolve("half", "half\n");
    git(&seat.dir, &["commit", "-q", "-m", "second half"]);
    waits(seat.take());
    seat.assert_waits_at(2, "g");
    seat.resolve("g", G);
    done(seat.take());
    seat.assert_waits_no_more();
    let subjects = git(&seat.dir, &["log", "--format=%s", "main..topic"]);
    assert_eq!(subjects, "four\nthree\ntwo\nsecond half\nfirst half");
    assert!(ids(&seat.dir, "main..topic").contains(&half));
}

#[test]
fn a_commit_squashed_with_jj_is_the_fix() {
    let seat = Seat::waits();
    jj_new(&seat.dir);
    write(&seat.dir, "f", F);
    jj_squash(&seat.dir);
    waits(seat.take());
    seat.assert_waits_at(2, "g");
    jj_new(&seat.dir);
    write(&seat.dir, "g", G);
    jj_squash(&seat.dir);
    let copied = done(seat.take());
    seat.assert_waits_no_more();
    seat.assert_same_changes(&copied);
    seat.assert_as_git_rebases(&FIXES);
}

#[test]
fn files_edited_where_jj_stands_are_the_fix_once_a_person_says_so() {
    let seat = Seat::waits();
    let f = || vec!["f".to_owned()];
    assert_not_taken(seat.take_resolved(), &NotTaken::HoldsConflict(f()));
    write(&seat.dir, "f", F);
    assert_eq!(seat.not_taken(), NotTaken::Unresolved(f()));
    match seat.take_resolved() {
        Taken::Waits(..) => {}
        other => panic!("{other:?}"),
    }
    write(&seat.dir, "g", G);
    done(seat.take_resolved());
    seat.assert_waits_no_more();
    seat.assert_as_git_rebases(&FIXES);
}

#[test]
fn half_a_fix_is_taken_and_one_sentence_names_the_marker_lines_left() {
    type Gives = fn(&Seat) -> Taken;
    let ways: [(&str, Gives); 4] = [
        ("<<<<<<<", |seat| {
            git(&seat.dir, &["add", "f"]);
            seat.take()
        }),
        ("=======", |seat| {
            git(&seat.dir, &["commit", "-q", "-a", "--no-edit"]);
            seat.take()
        }),
        (">>>>>>>", Seat::take_resolved),
        ("=======", |seat| {
            let half = read(&seat.dir, "f");
            jj_new(&seat.dir);
            write(&seat.dir, "f", &half);
            jj_squash(&seat.dir);
            seat.take()
        }),
    ];
    for (mark, gives) in ways {
        let seat = Seat::waits();
        let text = read(&seat.dir, "f");
        let mut half: Vec<&str> = text.lines().collect();
        half.retain(|line| !line.starts_with(mark));
        assert_eq!(half.len() + 1, text.lines().count());
        write(&seat.dir, "f", &(half.join("\n") + "\n"));
        let marks = ["<<<<<<<", "|||||||", "=======", ">>>>>>>"];
        let is_mark = |line: &str| marks.iter().any(|mark| line.starts_with(mark));
        let left = half.iter().enumerate().filter(|(_, line)| is_mark(line));
        let left: Vec<String> = left.map(|(n, _)| format!("f:{}", n + 1)).collect();
        assert!(left.len() >= 2, "{text}");

        let Taken::Waits(_, Some(told)) = gives(&seat) else {
            panic!("{mark}: nothing was said")
        };
        let said = told.to_string();
        assert!(said.ends_with(&format!(": {}", left.join(", "))), "{said}");
        seat.assert_waits_at(2, "g");
        assert_eq!(read(&seat.dir, "f"), half.join("\n") + "\n");
        seat.resolve("g", G);
        done(seat.take());
        seat.assert_waits_no_more();
    }
}

#[test]
fn lines_like_markers_are_told_of_only_where_the_conflict_was_and_only_new_ones() {
    let title = b"a title\n=======\n";
    let base = [title.as_slice(), b"1\n"].concat();
    let ahead = [title.as_slice(), b"2\n"].concat();
    let topic = [title.as_slice(), b"3\n"].concat();
    let seat = Seat::at_f(Some(&base), Some(&ahead), Some(&topic));
    seat.put();
    seat.resolve("f", "a title\n=======\n2 and 3\n");
    seat.resolve("k", "k\n>>>>>>> quoted\n");
    done(seat.take());
    seat.assert_waits_no_more();
}

#[test]
fn a_file_edited_after_it_was_added_is_not_taken() {
    let seat = Seat::waits();
    seat.resolve("f", F);
    write(&seat.dir, "k", "edited\n");
    assert_eq!(seat.not_taken(), NotTaken::Unstaged(vec!["k".to_owned()]));
}

#[test]
fn an_edit_beside_a_commit_made_with_git_is_not_taken() {
    let seat = Seat::waits();
    seat.resolve("f", F);
    git(&seat.dir, &["commit", "-q", "--no-edit"]);
    seat.resolve("k", "edited\n");
    let edited = vec!["k".to_owned()];
    assert_eq!(seat.not_taken(), NotTaken::Uncommitted(edited));
}

#[test]
fn a_reset_leaves_the_commit_out_and_one_sentence_names_it() {
    let seat = Seat::waits();
    reset(&seat.dir, "HEAD");
    let Taken::Waits(_, Some(told)) = seat.take() else {
        panic!("the commit was not left out")
    };
    let said = told.to_string();
    let old = &seat.copied.copies[0].0;
    assert!(said.contains("one") && said.contains(&old.short().to_string()));
    seat.assert_waits_at(2, "g");
    assert_eq!(read(&seat.dir, "f"), numbered("main", "9"));
    seat.resolve("g", G);
    done(seat.take());
    seat.assert_waits_no_more();
    let subjects = git(&seat.dir, &["log", "--format=%s", "main..topic"]);
    assert_eq!(subjects, "four\nthree\ntwo");
}

#[test]
fn anything_else_is_not_guessed_at_and_can_be_put_back() {
    type Case = (&'static str, fn(&Seat), fn(&NotTaken) -> bool);
    let cases: [Case; 7] = [
        (
            "another branch",
            |seat| {
                reset(&seat.dir, "HEAD");
                git(&seat.dir, &["switch", "-q", "-c", "other"]);
            },
            |why| matches!(why, NotTaken::Elsewhere(_)),
        ),
        (
            "its own branch",
            |seat| {
                reset(&seat.dir, "HEAD");
                git(&seat.dir, &["switch", "-q", "topic"]);
            },
            |why| matches!(why, NotTaken::Elsewhere(_)),
        ),
        (
            "another commit",
            |seat| {
                reset(&seat.dir, "topic");
            },
            |why| matches!(why, NotTaken::Elsewhere(_)),
        ),
        (
            "the commit below amended",
            |seat| {
                git(&seat.dir, &["add", "f"]);
                git(&seat.dir, &["commit", "-q", "--amend", "-m", "amended"]);
            },
            |why| matches!(why, NotTaken::Elsewhere(_)),
        ),
        (
            "jj new on the conflict",
            |seat| jj_new(&seat.dir),
            |why| matches!(why, NotTaken::InConflict(..)),
        ),
        (
            "the copies abandoned",
            |seat| {
                let tip = seat.copied.tip.clone();
                jj(&seat.dir, |repo| {
                    let tip = commit_at(repo, tip.as_str());
                    repo.record_abandoned_commit(&tip);
                });
                seat.resolve("f", F);
            },
            |why| *why == NotTaken::CopiesGone,
        ),
        (
            "the branch moved",
            |seat| {
                git(&seat.dir, &["branch", "-f", "topic", "topic~1"]);
                seat.resolve("f", F);
            },
            |why| *why == NotTaken::BranchMoved,
        ),
    ];
    for (what, does, is_said) in cases {
        let seat = Seat::waits();
        does(&seat);
        let branch = git(&seat.dir, &["rev-parse", "topic"]);
        let why = seat.not_taken();
        assert!(is_said(&why), "{what}: {why}");
        let names_jj = why.to_string().contains("jj squash");
        assert_eq!(why.is_past_fixing(), !names_jj, "{what}: {why}");
        waiting::put_back(&seat.dir).unwrap();
        assert_eq!(git(&seat.dir, &["rev-parse", "topic"]), branch, "{what}");
        assert_eq!(git(&seat.dir, &["branch", "--show-current"]), "topic");
        assert_eq!(git(&seat.dir, &["status", "--porcelain"]), "", "{what}");
        assert!(waiting::read(&seat.private()).unwrap().is_none(), "{what}");
        seat.assert_no_conflict_in_git();
    }
}

#[test]
fn a_file_with_no_markers_that_only_jj_said_is_resolved_is_asked_about() {
    let gone = Seat::at_f(Some(b"1\n"), None, Some(b"3\n"));
    let binary = Seat::at_f(Some(b"\x001"), Some(b"\x002"), Some(b"\x003"));
    for seat in [gone, binary] {
        seat.put();
        assert_eq!(seat.not_taken(), NotTaken::Unresolved(vec!["f".to_owned()]));
        jj_new(&seat.dir);
        write(&seat.dir, "k", "beside it\n");
        jj_squash(&seat.dir);
        assert_eq!(seat.not_taken(), NotTaken::OneSided(vec!["f".to_owned()]));
        done(seat.take_resolved());
        seat.assert_waits_no_more();
    }
}

/// `jj` takes a file as it stands on disk, so where git converts it, what it
/// takes of a file nobody touched is not the text that was put there.
#[test]
fn a_file_git_converts_that_only_jj_said_is_resolved_is_asked_about() {
    let seat = || {
        let attributes: Option<&[u8]> = Some(b"f text=auto eol=crlf\n");
        let base: Files<'_> = &[(".gitattributes", attributes), ("f", Some(b"1\n"))];
        let seat = Seat::new(base, &[("f", None)], &[("one", &[("f", Some(b"3\n"))])]);
        seat.put();
        seat
    };
    let untouched = seat();
    jj_new(&untouched.dir);
    assert_eq!(
        untouched.not_taken(),
        NotTaken::OneSided(vec!["f".to_owned()])
    );

    let edited = seat();
    write(&edited.dir, "f", "mine\r\n");
    jj_new(&edited.dir);
    done(edited.take());
    edited.assert_waits_no_more();
}

#[test]
fn a_file_deleted_on_one_side_is_settled_with_git_add_or_git_rm() {
    for keep in [true, false] {
        let seat = Seat::at_f(Some(b"1\n"), Some(b"2\n"), None);
        seat.put();
        assert_eq!(git(&seat.dir, &["status", "--porcelain"]), "UD f");
        let taken = match keep {
            true => {
                git(&seat.dir, &["add", "f"]);
                seat.take()
            }
            false => {
                git(&seat.dir, &["rm", "-q", "f"]);
                seat.take()
            }
        };
        match (keep, taken) {
            (true, Taken::Done(_, Some(_))) | (false, Taken::Done(_, None)) => {}
            (_, other) => panic!("{other:?}"),
        }
        assert_eq!(seat.dir.join("f").exists(), keep);
        seat.assert_waits_no_more();
    }
}

#[test]
fn gits_gc_leaves_every_copy_while_it_waits() {
    let seat = Seat::waits();
    for (_, copy) in &seat.copied.copies {
        let jjs_own = format!("refs/jj/keep/{}", copy.as_ref().unwrap());
        git(&seat.home, &["update-ref", "-d", &jjs_own]);
    }
    git(&seat.home, &["gc", "-q", "--prune=now"]);
    for (_, copy) in &seat.copied.copies {
        git(
            &seat.home,
            &["cat-file", "-e", copy.as_ref().unwrap().as_str()],
        );
    }
    seat.resolve("f", F);
    waits(seat.take());
    seat.resolve("g", G);
    done(seat.take());
    seat.assert_as_git_rebases(&FIXES);
}

#[test]
fn a_checkout_put_back_is_as_it_was_and_what_was_edited_is_kept() {
    let seat = Seat::four();
    let before = git(&seat.dir, &["ls-files", "--stage"]);
    seat.put();
    write(&seat.dir, "f", F);
    let back = waiting::put_back(&seat.dir).unwrap();
    assert_eq!(back.tip, seat.copied.was);
    assert_eq!(git(&seat.dir, &["ls-files", "--stage"]), before);
    assert_eq!(git(&seat.dir, &["status", "--porcelain"]), "");
    assert_eq!(read(&seat.dir, "f"), numbered("one", "9"));
    seat.assert_waits_no_more();
    let [kept] = back.kept.as_slice() else {
        panic!("{:?}", back.kept)
    };
    let kept = kept.backup().tip.id().as_str().to_owned();
    let shown = git(&seat.home, &["show", &format!("{kept}:f")]);
    assert_eq!(shown, F.trim_end());
}

#[test]
fn commits_made_in_a_checkout_that_is_put_back_are_kept() {
    let seat = Seat::waits();
    seat.resolve("f", F);
    git(&seat.dir, &["commit", "-q", "--no-edit"]);
    let made = git(&seat.dir, &["rev-parse", "HEAD"]);
    let back = waiting::put_back(&seat.dir).unwrap();
    seat.assert_waits_no_more();
    let kept: Vec<_> = back.kept.iter().map(|k| k.backup().tip.id()).collect();
    let holds = |id: &&CommitId| ids(&seat.home, id.as_str()).contains(&made);
    assert!(kept.iter().any(holds), "{kept:?}");
}

#[test]
fn copies_onto_a_newer_base_show_where_nobody_began_and_nowhere_else() {
    let seat = Seat::waits();
    commit(&seat.home, &[("k", Some(b"newer\n"))], "newer");
    let newer = copies(&seat.dir, "main");
    write(&seat.dir, "unrelated", "new\n");
    let private = seat.private();
    let was = waiting::read(&private).unwrap().unwrap();
    assert!(!was.is_begun(&Session::open(&seat.dir).unwrap()).unwrap());
    waiting::put(&seat.dir, newer.clone()).unwrap();
    seat.assert_waits_at(0, "f");
    assert_eq!(read(&seat.dir, "k"), "newer\n");
    assert_eq!(read(&seat.dir, "unrelated"), "new\n");
    let heads = listed_heads(&seat);
    assert!(heads.contains(&newer.tip.as_str().to_owned()));
    assert!(!heads.contains(&seat.copied.tip.as_str().to_owned()));

    type Begins = fn(&Path);
    let begins: [Begins; 3] = [
        |dir| write(dir, "f", F),
        |dir| drop(git(dir, &["add", "f"])),
        |dir| {
            reset(dir, "HEAD");
        },
    ];
    for begin in begins {
        let seat = Seat::waits();
        commit(&seat.home, &[("k", Some(b"newer\n"))], "newer");
        let newer = copies(&seat.dir, "main");
        begin(&seat.dir);
        let was = waiting::read(&seat.private()).unwrap().unwrap();
        assert!(was.is_begun(&Session::open(&seat.dir).unwrap()).unwrap());
        let before = seat.state();
        waiting::put(&seat.dir, newer).unwrap_err();
        assert_eq!(seat.state(), before);
    }
}

fn listed_heads(seat: &Seat) -> Vec<String> {
    let repo = seat.repo();
    repo.view().heads().iter().map(|id| id.hex()).collect()
}

#[test]
fn a_store_whose_copies_wait_is_not_empty_to_who_would_remove_it() {
    let seat = Seat::waits();
    let store = jj_vcs().open_store(&seat.home).unwrap();
    let view = store.view().unwrap();
    assert!(view.kept.unclaimed.is_empty(), "{:?}", view.kept.unclaimed);
    let held = crate::vcs::held_by_no_remote(&store, &view).unwrap();
    let tip = seat.copied.tip.short();
    let named = held.iter().any(|held| held.to_string().contains(tip));
    assert!(named, "{held:?}");
}

#[test]
fn a_checkout_removed_while_it_waits_takes_its_copies_with_it() {
    let seat = Seat::waits();
    reset(&seat.dir, "HEAD");
    let vcs = jj_vcs();
    let checkout = vcs.open(&seat.dir).unwrap();
    let seen = checkout.view().unwrap();
    let store = vcs.open_store(&seat.home).unwrap();
    let removed = store
        .linked()
        .unwrap()
        .remove_checkout(checkout, &seen, None);
    removed.unwrap();
    assert!(!seat.dir.exists());
    assert_eq!(held_for_waits(&seat.home), "");
    let repo = jj_workspace(&seat.home).load_at_head().block_on().unwrap();
    let tip = seat.copied.tip.as_str();
    assert!(repo.view().heads().iter().all(|head| head.hex() != tip));
}

/// `topic` with `main` merged in, as one commit that conflicts at `f`.
fn merged(seat: &Seat) -> Copied {
    let repo = jj_workspace(&seat.dir).load_at_head().block_on().unwrap();
    let mut tx = repo.start_transaction();
    let sides = ["topic", "main"].map(|name| {
        let at = git(&seat.dir, &["rev-parse", name]);
        commit_at(tx.repo(), &at)
    });
    let tree = merge_commit_trees(tx.repo(), &sides).block_on().unwrap();
    assert!(tree.has_conflict());
    let parents = sides.iter().map(|side| side.id().clone()).collect();
    let merge = tx.repo_mut().new_commit(parents, tree);
    let merge = merge.set_description("merge main\n").write();
    Copied {
        tip: id(&merge.block_on().unwrap().id().hex()),
        onto: seat.copied.was.clone(),
        copies: Vec::new(),
        ..seat.copied.clone()
    }
}

#[test]
fn a_merge_that_waits_is_a_merge_whatever_its_fix_is() {
    let fixes: [fn(&Path); 3] = [
        |dir| {
            write(dir, "f", F);
            git(dir, &["add", "f"]);
        },
        |dir| {
            write(dir, "f", F);
            git(dir, &["add", "f"]);
            git(dir, &["commit", "-q", "--no-edit"]);
        },
        |dir| {
            reset(dir, "HEAD");
        },
    ];
    for fix in fixes {
        let seat = Seat::at_f(Some(b"1\n"), Some(b"2\n"), Some(b"3\n"));
        waiting::put(&seat.dir, merged(&seat)).unwrap();
        assert_eq!(git(&seat.dir, &["status", "--porcelain"]), "UU f");
        fix(&seat.dir);
        done(seat.take());
        seat.assert_waits_no_more();
        let parents = git(&seat.dir, &["log", "-1", "--format=%P %s", "topic"]);
        let main = git(&seat.dir, &["rev-parse", "main"]);
        let expected = format!("{} {main} merge main", seat.copied.was);
        assert_eq!(parents, expected);
        assert_eq!(git(&seat.dir, &["status", "--porcelain"]), "");
    }
}

#[cfg(unix)]
#[test]
fn what_git_would_sign_is_signed_once_no_copy_waits() {
    let seat = Seat::waits();
    let signer = seat.home.with_extension("signer");
    let says = "#!/bin/sh\nfor last; do :; done\n\
        sign() { printf '%s\\n' '-----BEGIN SSH SIGNATURE-----' x '-----END SSH SIGNATURE-----'; }\n\
        if [ \"$last\" = git ]; then cat > /dev/null; sign; else sign > \"$last.sig\"; fi\n";
    std::fs::write(&signer, says).unwrap();
    let runs = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(&signer, runs).unwrap();
    for (key, value) in [
        ("gpg.format", "ssh"),
        ("gpg.ssh.program", signer.to_str().unwrap()),
        ("user.signingKey", "key::ssh-ed25519 AAAA"),
        ("commit.gpgSign", "true"),
    ] {
        git(&seat.home, &["config", key, value]);
    }
    seat.resolve("f", F);
    waits(seat.take());
    seat.resolve("g", G);
    let copied = done(seat.take());
    seat.assert_waits_no_more();
    seat.assert_same_changes(&copied);
    let made = ids(&seat.dir, "main..topic");
    assert_eq!(made.len(), 4);
    for id in made {
        let text = git(&seat.dir, &["cat-file", "commit", &id]);
        assert!(text.contains("\ngpgsig "), "{text}");
    }
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
enum Does {
    Put,
    ShowNext,
    Finish,
    PutBack,
}

#[test]
fn an_end_at_each_step_of_waiting_leaves_it_waiting_or_not() {
    ends_at_each_step(
        Does::Put,
        "an_end_at_each_step_of_waiting_leaves_it_waiting_or_not",
    );
}

#[test]
fn an_end_at_each_step_to_the_next_conflict_leaves_one_or_the_other() {
    ends_at_each_step(
        Does::ShowNext,
        "an_end_at_each_step_to_the_next_conflict_leaves_one_or_the_other",
    );
}

#[test]
fn an_end_at_each_step_of_the_last_fix_leaves_it_there_or_taken() {
    ends_at_each_step(
        Does::Finish,
        "an_end_at_each_step_of_the_last_fix_leaves_it_there_or_taken",
    );
}

#[test]
fn an_end_at_each_step_of_putting_back_leaves_it_waiting_or_back() {
    ends_at_each_step(
        Does::PutBack,
        "an_end_at_each_step_of_putting_back_leaves_it_waiting_or_back",
    );
}

/// Wherever it ends, the next open is before it or after it, and what a person
/// made is there or in a restore point.
fn ends_at_each_step(does: Does, test: &str) {
    if let Some(part) = part() {
        let (does, dir, copied): (Does, PathBuf, Copied) = serde_json::from_value(part).unwrap();
        does.run(&dir, copied).unwrap();
        return;
    }
    let test = format!("jj::waiting_tests::{test}");
    let steps = [Ends::Killed, Ends::Failing]
        .into_iter()
        .flat_map(|ends| STEPS.map(|step| (ends, step)));
    for (ends, (step, is_finished)) in steps {
        let seat = Seat::four();
        if !matches!(does, Does::Put) {
            seat.put();
        }
        if matches!(does, Does::ShowNext | Does::PutBack) {
            seat.resolve("f", F);
        }
        if matches!(does, Does::Finish) {
            seat.resolve("f", F);
            waits(seat.take());
            seat.resolve("g", G);
        }
        let what = format!("{does:?} at {step}, {ends:?}");
        match ends {
            Ends::Killed => {
                let part = serde_json::json!((does, &seat.dir, &seat.copied));
                killed_at(step, &test, &part);
            }
            Ends::Failing => {
                meanwhile(step, || Err(super::failed("write", "a step failed")));
                does.run(&seat.dir, seat.copied.clone()).unwrap_err();
            }
        }
        seat.assert_no_conflict_in_git();
        drop(Session::open(&seat.dir).unwrap());
        seat.assert_no_conflict_in_git();
        let is_finished = match ends {
            Ends::Killed => is_finished,
            Ends::Failing => step == "store-published",
        };
        let now = waiting::read(&seat.private()).unwrap();
        match (does, is_finished) {
            (Does::Put, false) => {
                assert!(now.is_none(), "{what}");
                seat.assert_waits_no_more();
                assert_eq!(git(&seat.dir, &["status", "--porcelain"]), "");
                seat.put();
                seat.assert_waits_at(0, "f");
            }
            (Does::Put, true) => seat.assert_waits_at(0, "f"),
            (Does::ShowNext, true) => seat.assert_waits_at(2, "g"),
            (Does::Finish | Does::PutBack, true) => {
                assert!(now.is_none(), "{what}");
                seat.assert_waits_no_more();
            }
            (_, false) => {
                assert!(now.is_some(), "{what}");
                let file = if matches!(does, Does::Finish) {
                    "g"
                } else {
                    "f"
                };
                let text = if matches!(does, Does::Finish) { G } else { F };
                assert_eq!(read(&seat.dir, file), text, "{what}");
                let staged = git(&seat.dir, &["show", &format!(":{file}")]);
                assert_eq!(staged, text.trim_end(), "{what}");
                does.run(&seat.dir, seat.copied.clone()).unwrap();
            }
        }
        let tip = git(&seat.dir, &["rev-parse", "topic"]);
        let moved = matches!(does, Does::Finish);
        assert_eq!(tip != seat.copied.was.as_str(), moved, "{what}");
    }
}

#[derive(Debug, Clone, Copy)]
enum Ends {
    Killed,
    Failing,
}

impl Does {
    fn run(self, dir: &Path, copied: Copied) -> Result<(), VcsError> {
        match self {
            Self::Put => drop(waiting::put(dir, copied)?),
            Self::ShowNext => {
                waits(waiting::take(dir, first(), Word::default())?);
            }
            Self::Finish => {
                done(waiting::take(dir, first(), Word::default())?);
            }
            Self::PutBack => drop(waiting::put_back(dir)?),
        }
        Ok(())
    }
}

#[test]
fn an_undo_of_the_verb_that_left_it_waiting_refuses_and_changes_nothing() {
    use crate::oplog::running::{self, Goes, Verb};
    let seat = Seat::four();
    let primary = seat.home.parent().unwrap().to_path_buf();
    running::writes(Verb {
        primary: primary.clone(),
        workspace: primary.clone(),
        name: "sync",
        goes: Goes::Fresh,
        tips: Box::new(Vec::new),
    });
    seat.put();
    let entry = running::returned(None).unwrap().unwrap();
    for text in [None, Some(F)] {
        if let Some(text) = text {
            seat.resolve("f", text);
        }
        let before = seat.state();
        let plan = crate::jj::undo::ended(&primary, &entry, true).unwrap();
        assert!(plan.is_err_and(|all| all.len() == 1));
        assert_eq!(seat.state(), before);
        assert!(waiting::read(&seat.private()).unwrap().is_some());
    }
}

fn leaving_blocks(home: &Path) -> Vec<LeaveBlock> {
    let vcs = jj_vcs();
    let judged = vcs.leaving().unwrap().judge(home).unwrap();
    judged.blocks
}

fn leave(home: &Path) -> LeaveHeld {
    let vcs = jj_vcs();
    let leaving = vcs.leaving().unwrap();
    let _locked = leaving.lock(home).unwrap();
    let held = leaving.hold(home).unwrap();
    leaving.release(home, &held).unwrap();
    leaving.remove(home).unwrap();
    held
}

#[test]
fn a_repository_is_not_left_while_a_checkout_of_it_waits_and_is_once_the_fix_is_taken() {
    let seat = Seat::waits();
    let before = seat.state();
    let waits = LeaveBlock::Waits {
        dir: seat.dir.clone(),
    };
    assert_eq!(leaving_blocks(&seat.home), [waits]);
    assert_eq!(seat.state(), before);
    seat.assert_waits_at(0, "f");

    for (path, text) in FIXES {
        seat.resolve(path, text);
        seat.take();
    }
    seat.assert_waits_no_more();
    assert_eq!(leaving_blocks(&seat.home), []);
    let held = leave(&seat.home);
    assert_eq!(held.stays, []);
    assert_eq!(held_for_waits(&seat.home), "");
    assert!(!seat.home.join(".jj").exists() && !seat.dir.join(".jj").exists());
}

#[test]
fn what_a_checkout_waits_with_stays_and_is_named_where_its_directory_is_gone() {
    let seat = Seat::waits();
    let (private, held_before) = (seat.private(), held_for_waits(&seat.home));
    std::fs::remove_dir_all(&seat.dir).unwrap();
    assert_eq!(leaving_blocks(&seat.home), []);

    let held = leave(&seat.home);

    let name = format!("{}side", RwvRef::Waits.prefix());
    let named = held.stays.iter().any(|stays| stays.what.contains(&name));
    assert!(named, "{:?}", held.stays);
    assert_eq!(held_for_waits(&seat.home), held_before);
    assert!(waiting::read(&private).unwrap().is_some());
}
