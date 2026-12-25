use super::moved_elsewhere_tests::git;
use super::whole_trees::count::during;
use super::JjVcs;
use crate::op_state::OpId;
use crate::vcs::{
    BringTo, CommitId, CommitWhat, DerivedContentPolicy, EditKind, Integrated, Integration,
    MoveWarrant, RecordKey, Vcs as _,
};
use std::path::{Path, PathBuf};

fn commit(dir: &Path, path: &str) -> CommitId {
    let at = dir.join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, format!("{path}\n")).unwrap();
    git(dir, &["add", path]);
    git(dir, &["commit", "-q", "-m", path]);
    id(dir, "HEAD")
}

fn id(dir: &Path, rev: &str) -> CommitId {
    CommitId::parse(&git(dir, &["rev-parse", rev])).unwrap()
}

/// `main` checked out, last moved there by rwv, with `ahead` two commits
/// ahead of where it was first.
fn checkout() -> (tempfile::TempDir, PathBuf) {
    let root = crate::tempdir().unwrap();
    let dir = crate::path_spelling::resolve(root.path()).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    for path in ["a", "d/a", "d/e/a", "f/a"] {
        commit(&dir, path);
    }
    git(&dir, &["branch", "-q", "start"]);
    git(&dir, &["switch", "-q", "-c", "ahead"]);
    let first = commit(&dir, "d/first");
    commit(&dir, "d/second");
    git(&dir, &["switch", "-q", "main"]);
    advance(&dir, first);
    (root, dir)
}

fn advance(dir: &Path, to: CommitId) {
    let checkout = JjVcs.open(dir).unwrap();
    let seen = checkout.view().unwrap();
    let to = BringTo::Advance {
        to,
        warrant: MoveWarrant::FastForward,
    };
    let plan = checkout.plan_bring(&seen, to).unwrap();
    checkout.bring(plan, None).unwrap();
}

#[track_caller]
fn assert_listed(by: Vec<String>, times: usize) {
    assert_eq!(by.len(), times, "whole trees were listed by {by:#?}");
}

#[test]
fn looking_at_a_checkout_rwv_wrote_last_lists_no_tree() {
    let (_root, dir) = checkout();
    let (view, by) = during(|| JjVcs.open(&dir).unwrap().view().unwrap());
    assert!(view.edits.is_empty(), "{:?}", view.edits);
    assert_listed(by, 0);
}

#[test]
fn looking_at_a_checkout_git_wrote_last_lists_no_tree() {
    let (_root, dir) = checkout();
    let at = commit(&dir, "g/a");
    std::fs::write(dir.join("staged"), "staged\n").unwrap();
    let ((), by) = during(|| {
        let view = JjVcs.open(&dir).unwrap().view().unwrap();
        assert_eq!(view.on.commit(), Some(&at));
        let paths: Vec<_> = view.edits.iter().map(|edit| edit.path.as_str()).collect();
        assert_eq!(paths, ["staged"]);
    });
    assert_listed(by, 0);
    git(&dir, &["add", "staged"]);
    git(&dir, &["rm", "-q", "--cached", "d/a"]);
    let view = JjVcs.open(&dir).unwrap().view().unwrap();
    let staged = view.edits.iter().filter(|edit| edit.next_commit);
    let staged: Vec<_> = staged
        .map(|edit| (edit.path.as_str(), edit.kind.clone()))
        .collect();
    assert_eq!(
        staged,
        [("d/a", EditKind::Removed), ("staged", EditKind::Added)]
    );
}

#[test]
fn a_fast_forward_lists_no_tree() {
    let (_root, dir) = checkout();
    let ((), by) = during(|| advance(&dir, id(&dir, "ahead")));
    assert!(dir.join("d/second").is_file());
    assert_listed(by, 0);
}

fn replayed(commits: usize) -> Vec<String> {
    let (_root, dir) = checkout();
    git(&dir, &["switch", "-q", "-c", "topic", "start"]);
    for n in 0..commits {
        commit(&dir, &format!("f/{n}"));
    }
    drop(JjVcs.open(&dir).unwrap().view().unwrap());
    let how = Integration::Replay {
        onto: id(&dir, "ahead"),
        from: id(&dir, "start"),
        derived: DerivedContentPolicy::keep_target_side(),
        key: RecordKey::Op {
            op: OpId::new_now(),
            n: 1,
        },
    };
    let (done, by) = during(|| {
        let checkout = JjVcs.open(&dir).unwrap();
        checkout.integrate(&checkout.view().unwrap(), how).unwrap()
    });
    assert!(matches!(done, Integrated::Done { .. }), "{done:?}");
    assert!(dir.join("d/second").is_file() && dir.join("f/0").is_file());
    by
}

#[test]
fn a_rebase_without_conflicts_lists_no_tree() {
    let (one, three) = (replayed(1), replayed(3));
    assert_eq!(
        (one.len(), three.len()),
        (0, 0),
        "whole trees were listed for three commits by {three:#?}"
    );
}

fn commit_staged(dir: &Path) -> CommitId {
    let checkout = JjVcs.open(dir).unwrap();
    let seen = checkout.view().unwrap();
    let staged = seen.edits.iter().filter(|edit| edit.next_commit);
    let what = CommitWhat::Paths(staged.map(|edit| edit.path.clone()).collect());
    let made = checkout.commit(&seen, what, "mine", &[], None).unwrap();
    made.id.unwrap()
}

#[test]
fn a_commit_of_what_git_staged_lists_a_tree_for_each_look_and_one_for_its_snapshot() {
    let (_root, dir) = checkout();
    write(&dir, &[("d/a", "edited\n"), ("new/a", "new\n")]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["rm", "-q", "f/a"]);
    let (made, by) = during(|| commit_staged(&dir));
    let tree = format!("{made}^{{tree}}");
    let wanted = git(&dir, &["write-tree"]);
    assert_eq!(git(&dir, &["rev-parse", &tree]), wanted);
    assert_listed(by, 3);
}

#[test]
fn a_commit_holds_what_its_hook_put_into_the_index() {
    let does = "echo hooked > hooked && git add hooked && git rm -q --cached d/e/a\n";
    let without_a_line = (!cfg!(windows)).then_some("");
    for line in std::iter::once("#!/bin/sh\n").chain(without_a_line) {
        let (_root, dir) = checkout();
        let hook = dir.join(".git/hooks/pre-commit");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        crate::write_executable(&hook, format!("{line}{does}"));
        write(&dir, &[("d/a", "edited\n")]);
        git(&dir, &["add", "d/a"]);
        let made = commit_staged(&dir);
        let held = git(&dir, &["ls-tree", "-r", "--name-only", made.as_str()]);
        assert_eq!(held, "a\nd/a\nd/first\nf/a\nhooked", "{line}");
        let text = git(&dir, &["show", &format!("{made}:d/a")]);
        assert_eq!(text, "edited");
    }
}

#[test]
fn the_trees_rwv_leaves_in_the_index_are_those_git_makes_of_it() {
    let (_root, dir) = checkout();
    let tree_of = |of: &str| git(&dir, &["rev-parse", of]);
    advance(&dir, id(&dir, "ahead"));
    for sub in ["d/", "d/e/", "f/"] {
        let held = git(&dir, &["write-tree", &format!("--prefix={sub}")]);
        assert_eq!(
            held,
            tree_of(&format!("HEAD:{}", sub.trim_end_matches('/')))
        );
    }
    write(&dir, &[("d/e/a", "edited\n"), ("g/h/a", "new\n")]);
    git(&dir, &["add", "-A"]);
    let made = git(&dir, &["write-tree"]);
    std::fs::remove_file(dir.join(".git/index")).unwrap();
    git(&dir, &["add", "-A"]);
    assert_eq!(git(&dir, &["write-tree"]), made);
}

#[test]
fn what_was_staged_before_a_move_is_still_read_as_staged_after_it() {
    let (_root, dir) = checkout();
    write(&dir, &[("f/a", "edited\n")]);
    git(&dir, &["add", "f/a"]);
    advance(&dir, id(&dir, "ahead"));
    let view = JjVcs.open(&dir).unwrap().view().unwrap();
    let edits: Vec<_> = view
        .edits
        .iter()
        .map(|edit| (edit.path.as_str(), edit.next_commit))
        .collect();
    assert_eq!(edits, [("f/a", true)]);
}

fn write(dir: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let at = dir.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
    }
}

/// Commit `files` ahead of `main`, with every change made since the last
/// commit, and have rwv bring the checkout there.
fn brought_to(dir: &Path, files: &[(&str, &str)]) {
    git(dir, &["switch", "-q", "-C", "next", "main"]);
    write(dir, files);
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "next"]);
    git(dir, &["switch", "-q", "main"]);
    advance(dir, id(dir, "next"));
}

#[test]
fn a_move_converts_by_the_attribute_files_of_each_directory_it_writes_in() {
    let (_root, dir) = checkout();
    let text = "one\ntwo\n";
    let files = [
        ("w/.gitattributes", "*.t eol=crlf\n"),
        ("w/at-the-top.t", text),
        ("w/x/y/deep.t", text),
        ("w/x/z/.gitattributes", "*.t eol=lf\n"),
        ("w/x/z/plain.t", text),
        ("v/plain.t", text),
    ];
    brought_to(&dir, &files);
    let read = |path: &str| std::fs::read_to_string(dir.join(path)).unwrap();
    assert_eq!(read("w/at-the-top.t"), "one\r\ntwo\r\n");
    assert_eq!(read("w/x/y/deep.t"), "one\r\ntwo\r\n");
    assert_eq!(read("w/x/z/plain.t"), text);
    let by_git = crate::git::as_git_writes(&dir, "v/plain.t", text.as_bytes());
    assert_eq!(read("v/plain.t").as_bytes(), by_git);
    assert_eq!(git(&dir, &["status", "--porcelain"]), "");
}

#[test]
fn an_attribute_file_the_move_takes_away_converts_nothing_it_writes() {
    // Written before the attribute file goes: `-` is sorted before `.`.
    let (_root, dir) = checkout();
    brought_to(
        &dir,
        &[("w/.gitattributes", "*.t eol=crlf\n"), ("w/-a.t", "one\n")],
    );
    assert_eq!(std::fs::read(dir.join("w/-a.t")).unwrap(), b"one\r\n");
    git(&dir, &["rm", "-q", "--cached", "w/.gitattributes"]);
    git(&dir, &["switch", "-q", "-C", "gone"]);
    write(&dir, &[("w/-a.t", "two\n")]);
    git(&dir, &["add", "w/-a.t"]);
    git(&dir, &["commit", "-q", "-m", "gone"]);
    git(&dir, &["switch", "-q", "-f", "main"]);
    advance(&dir, id(&dir, "gone"));
    assert!(!dir.join("w/.gitattributes").exists());
    let by_git = crate::git::as_git_writes(&dir, "w/-a.t", b"two\n");
    assert_eq!(std::fs::read(dir.join("w/-a.t")).unwrap(), by_git);
    assert_eq!(git(&dir, &["status", "--porcelain"]), "");
}

/// A long-running filter that changes nothing, and writes down which process
/// was asked what.
#[cfg(unix)]
const KEEPS: &str = r#"
packet() { length=$(dd bs=1 count=4 2>/dev/null); [ -n "$length" ] || exit 0; }
body() { dd bs=1 count=$((0x$length - 4)) 2>/dev/null; }
rest() { while packet; [ "$length" != 0000 ]; do body; done >/dev/null; }
rest
printf '0016git-filter-server\n000eversion=2\n0000'
rest
printf '0015capability=clean\n0016capability=smudge\n0000'
while packet; do
  echo "$$ $(body)" >> "$1"
  rest
  while packet; [ "$length" != 0000 ]; do printf %s "$length"; body; done > "$1.$$"
  printf '0013status=success\n0000'
  cat "$1.$$"
  printf 00000000
done
"#;

/// `main` checked out below `next`, which holds a file for the filter in each
/// of `dirs`, and where the filter writes down what it is asked.
#[cfg(unix)]
fn filtered(dirs: &[&str]) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let (root, dir) = checkout();
    let private = dir.join(".git");
    let (program, asked) = (private.join("keeps"), private.join("asked"));
    std::fs::write(&program, KEEPS).unwrap();
    let command = format!("sh '{}' '{}'", program.display(), asked.display());
    git(&dir, &["config", "filter.keeps.process", &command]);
    git(&dir, &["config", "filter.keeps.required", "true"]);
    git(&dir, &["switch", "-q", "-c", "next"]);
    for sub in dirs {
        let (rule, file) = (format!("{sub}/.gitattributes"), format!("{sub}/a.t"));
        write(&dir, &[(&rule, "*.t filter=keeps\n"), (&file, sub)]);
    }
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "next"]);
    git(&dir, &["switch", "-q", "main"]);
    std::fs::write(&asked, "").unwrap();
    (root, dir, asked)
}

#[cfg(unix)]
#[test]
fn one_filter_process_writes_the_files_of_directories_with_attributes_of_their_own() {
    let dirs = ["p", "q", "r"];
    let (_root, dir, asked) = filtered(&dirs);
    advance(&dir, id(&dir, "next"));
    for sub in dirs {
        let file = dir.join(sub).join("a.t");
        assert_eq!(std::fs::read_to_string(file).unwrap(), sub);
    }
    let asked = std::fs::read_to_string(&asked).unwrap();
    let by: Vec<&str> = asked
        .lines()
        .filter_map(|line| line.strip_suffix(" command=smudge"))
        .collect();
    assert_eq!(by.len(), 3, "{asked}");
    assert!(by.iter().all(|process| *process == by[0]), "{asked}");
}

#[cfg(unix)]
#[test]
fn a_branch_that_moved_under_edited_files_starts_no_filter_for_each_of_them() {
    let started = |dirs: &[&str]| {
        let (_root, dir, asked) = filtered(dirs);
        advance(&dir, id(&dir, "next"));
        let old = id(&dir, "main");
        let beside = crate::tempdir().unwrap();
        let elsewhere = beside.path().join("elsewhere");
        let to = elsewhere.to_str().unwrap();
        git(&dir, &["worktree", "add", "-q", "-b", "later", to]);
        for sub in dirs {
            write(&elsewhere, &[(&format!("{sub}/a.t"), "later\n")]);
        }
        git(&elsewhere, &["commit", "-qam", "later"]);
        let later = id(&elsewhere, "HEAD");
        git(
            &elsewhere,
            &[
                "update-ref",
                "refs/heads/main",
                later.as_str(),
                old.as_str(),
            ],
        );
        for sub in dirs {
            write(&dir, &[(&format!("{sub}/a.t"), "edited\n")]);
        }
        std::fs::write(&asked, "").unwrap();
        let view = JjVcs.open(&dir).unwrap().view().unwrap();
        let standings = view.path_standings(true).unwrap();
        assert_eq!(standings.iter().filter(|s| s.moved).count(), dirs.len());
        let asked = std::fs::read_to_string(&asked).unwrap();
        let by = asked.lines().filter_map(|line| line.split_once(' '));
        let by: std::collections::BTreeSet<&str> = by.map(|(process, _)| process).collect();
        assert!(!by.is_empty());
        by.len()
    };
    assert_eq!(started(&["p"]), started(&["p", "q", "r"]));
}
