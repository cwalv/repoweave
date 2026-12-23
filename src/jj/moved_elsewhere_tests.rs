use super::engine::Session;
use super::jj_vcs;
use jj_command::{colocate, commit_at, jj, jj_workspace, rebase};
use jj_lib::object_id::ObjectId as _;
use jj_lib::ref_name::WorkspaceName;
use jj_lib::repo::{ReadonlyRepo, Repo as _};
use jj_lib::repo_path::RepoPath;
use pollster::FutureExt as _;
use std::path::{Path, PathBuf};

#[path = "../../tests/common/jj_command.rs"]
pub(super) mod jj_command;

pub(super) fn git(dir: &Path, args: &[&str]) -> String {
    let out = crate::test_env::command("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
}

pub(super) struct Two {
    _tmp: tempfile::TempDir,
    pub(super) home: PathBuf,
    pub(super) side: PathBuf,
}

pub(super) fn numbered(first: &str, last: &str) -> String {
    format!("{first}\n2\n3\n4\n5\n6\n7\n8\n{last}\n")
}

/// The home checkout on `main`, one commit ahead, and `side` on a branch `b`
/// holding the commit "two", each a jj workspace rwv has opened.
pub(super) fn two_checkouts() -> Two {
    two_checkouts_of(|home, side| {
        drop(Session::open(home).unwrap());
        drop(Session::open(side).unwrap());
    })
}

pub(super) fn two_checkouts_of(then: impl FnOnce(&Path, &Path)) -> Two {
    let tmp = crate::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let (home, side) = (root.join("home"), root.join("side"));
    std::fs::create_dir(&home).unwrap();
    git(&home, &["init", "-q", "-b", "main"]);
    for file in ["f", "g", "k"] {
        std::fs::write(home.join(file), numbered("1", "9")).unwrap();
    }
    git(&home, &["add", "."]);
    git(&home, &["commit", "-q", "-m", "base"]);
    let at = side.to_str().unwrap();
    git(&home, &["worktree", "add", "-q", "-b", "b", at]);
    std::fs::write(side.join("g"), numbered("two", "9")).unwrap();
    git(&side, &["commit", "-q", "-am", "two"]);
    std::fs::write(home.join("f"), numbered("main", "9")).unwrap();
    std::fs::write(home.join("new"), "new\n").unwrap();
    git(&home, &["add", "."]);
    git(&home, &["commit", "-q", "-m", "ahead"]);
    then(&home, &side);
    Two {
        _tmp: tmp,
        home,
        side,
    }
}

/// `jj rebase -b b -d main`, run in the home checkout.
fn rebase_b_onto_main(at: &Two) {
    rebase(&at.home, &tip(at, "b"), &tip(at, "main"));
}

pub(super) fn tip(at: &Two, name: &str) -> String {
    git(&at.side, &["rev-parse", name])
}

pub(super) fn read(dir: &Path, file: &str) -> String {
    std::fs::read_to_string(dir.join(file)).unwrap()
}

pub(super) fn write(dir: &Path, file: &str, text: &str) {
    std::fs::write(dir.join(file), text).unwrap();
}

/// `side` stands on `b` at `tip`, `edits` are all git sees changed there, and
/// jj holds one version of each change and nothing but the two checkouts'.
pub(super) fn assert_stands_on_b(at: &Two, tip: &str, edits: &str) {
    assert_eq!(git(&at.side, &["rev-parse", "refs/heads/b"]), tip);
    assert_eq!(git(&at.side, &["symbolic-ref", "HEAD"]), "refs/heads/b");
    assert_eq!(git(&at.side, &["status", "--porcelain"]), edits);
    assert_jj_agrees(at, tip);
}

fn assert_jj_agrees(at: &Two, stands_on: &str) {
    let repo = jj_workspace(&at.home).load_at_head().block_on().unwrap();
    let files = |name: &WorkspaceName| {
        let id = repo.view().get_wc_commit_id(name).unwrap().clone();
        repo.store().get_commit(&id).unwrap()
    };
    let side = files(WorkspaceName::new("side"));
    let home = files(WorkspaceName::DEFAULT);
    assert_eq!(side.parent_ids()[0].hex(), stands_on);
    let two = commit_at(repo.as_ref(), stands_on);
    for commit in [&side, &two] {
        let found = repo.resolve_change_id(commit.change_id()).block_on();
        let found = found.unwrap().expect("a commit's change is known");
        assert!(!found.is_divergent(), "{found:?}");
    }
    let mut heads: Vec<String> = repo.view().heads().iter().map(|id| id.hex()).collect();
    let mut expected = vec![side.id().hex(), home.id().hex()];
    heads.sort();
    expected.sort();
    assert_eq!(heads, expected, "a commit nobody made is left in jj's log");
}

fn jj_operation(at: &Two) -> String {
    let repo = jj_workspace(&at.home).load_at_head().block_on().unwrap();
    repo.op_id().hex()
}

/// Everything of `side` a refusal must leave: its files, its index, HEAD and
/// HEAD's log, every ref, and jj's operation.
fn state(at: &Two) -> Vec<(String, Vec<u8>)> {
    let private = PathBuf::from(git(&at.side, &["rev-parse", "--absolute-git-dir"]));
    let mut found = Vec::new();
    for entry in std::fs::read_dir(&at.side).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            let name = entry.file_name().to_string_lossy().into_owned();
            found.push((name, std::fs::read(entry.path()).unwrap()));
        }
    }
    found.sort();
    for file in ["index", "HEAD", "logs/HEAD"] {
        found.push((file.to_owned(), std::fs::read(private.join(file)).unwrap()));
    }
    assert!(!private.join("rwv-jj-writing").exists());
    let refs = git(&at.side, &["for-each-ref"]);
    found.push(("refs".to_owned(), refs.into_bytes()));
    found.push(("operation".to_owned(), jj_operation(at).into_bytes()));
    found
}

/// Open `side`, which refuses with nothing written; what it says.
fn refused(at: &Two) -> String {
    let before = state(at);
    let said = match Session::open(&at.side) {
        Ok(_) => panic!("the checkout opened"),
        Err(e) => format!("{e:#}"),
    };
    assert!(before == state(at), "a refusal wrote something: {said}");
    assert!(!said.contains("update-stale"), "{said}");
    said
}

#[test]
fn a_checkout_whose_branch_a_jj_rebase_elsewhere_moved_opens_on_the_new_commit() {
    let at = two_checkouts();
    write(&at.side, "k", &numbered("1", "edited"));
    let old = tip(&at, "HEAD");
    rebase_b_onto_main(&at);
    let new = tip(&at, "refs/heads/b");
    assert_ne!(old, new);

    drop(Session::open(&at.side).unwrap());

    assert_stands_on_b(&at, &new, " M k");
    assert_eq!(read(&at.side, "k"), numbered("1", "edited"));
    assert_eq!(read(&at.side, "f"), numbered("main", "9"));
    assert_eq!(read(&at.side, "new"), "new\n");
}

#[test]
fn a_sparse_checkout_moved_elsewhere_keeps_the_path_outside_its_set() {
    let at = two_checkouts();
    git(
        &at.side,
        &["sparse-checkout", "set", "--no-cone", "/*", "!/f"],
    );
    assert!(!at.side.join("f").exists());
    rebase_b_onto_main(&at);

    drop(Session::open(&at.side).unwrap());

    let new = tip(&at, "refs/heads/b");
    assert_stands_on_b(&at, &new, "");
    assert!(!at.side.join("f").exists());
    assert_eq!(read(&at.side, "new"), "new\n");
    assert_eq!(
        git(&at.side, &["show", "HEAD:f"]),
        numbered("main", "9").trim_end()
    );
    assert!(git(&at.side, &["ls-files", "-t", "f"]).starts_with("S "));
}

#[test]
fn a_checkout_with_no_edits_moved_elsewhere_opens_clean() {
    let at = two_checkouts();
    rebase_b_onto_main(&at);
    drop(Session::open(&at.side).unwrap());
    assert_stands_on_b(&at, &tip(&at, "refs/heads/b"), "");
    let operation = jj_operation(&at);
    drop(Session::open(&at.side).unwrap());
    assert_eq!(jj_operation(&at), operation, "a second opening wrote");
}

#[test]
fn edits_snapshotted_before_the_move_and_staged_ones_are_carried_as_they_stood() {
    let at = two_checkouts();
    write(&at.side, "k", &numbered("1", "seen by jj"));
    write(&at.side, "added", "added\n");
    git(&at.side, &["add", "added"]);
    drop(Session::open(&at.side).unwrap());
    rebase_b_onto_main(&at);
    write(&at.side, "k", &numbered("1", "edited again"));
    write(&at.side, "f", &numbered("1", "beside main's line"));

    drop(Session::open(&at.side).unwrap());

    let new = tip(&at, "refs/heads/b");
    assert_stands_on_b(&at, &new, "A  added\n M f\n M k");
    assert_eq!(read(&at.side, "k"), numbered("1", "edited again"));
    assert_eq!(read(&at.side, "f"), numbered("main", "beside main's line"));
}

#[test]
fn a_commit_git_made_since_rwv_looked_is_followed_to_its_rebased_copy() {
    let at = two_checkouts();
    std::fs::write(at.side.join(".gitignore"), "ignored\n").unwrap();
    write(&at.side, "ignored", "but committed\n");
    git(&at.side, &["add", "-f", ".gitignore", "ignored"]);
    git(&at.side, &["commit", "-q", "-m", "three"]);
    git(&at.side, &["reset", "-q", "--soft", "main~1"]);
    git(&at.side, &["commit", "-q", "-m", "two and three"]);
    write(&at.side, "k", &numbered("1", "edited"));
    rebase_b_onto_main(&at);

    drop(Session::open(&at.side).unwrap());

    assert_eq!(read(&at.side, "ignored"), "but committed\n");
    let new = tip(&at, "refs/heads/b");
    assert_eq!(git(&at.side, &["symbolic-ref", "HEAD"]), "refs/heads/b");
    assert_eq!(git(&at.side, &["status", "--porcelain"]), " M k");
    assert_eq!(tip(&at, "b~1"), tip(&at, "main"));
    let repo = jj_workspace(&at.home).load_at_head().block_on().unwrap();
    let copy = commit_at(repo.as_ref(), &new);
    let found = repo.resolve_change_id(copy.change_id()).block_on().unwrap();
    assert!(!found.unwrap().is_divergent());
    let files = repo.view().get_wc_commit_id(WorkspaceName::new("side"));
    let files = repo.store().get_commit(files.unwrap()).unwrap().tree();
    let ignored = RepoPath::from_internal_string("ignored").unwrap();
    let held = files.path_value(ignored).block_on().unwrap();
    assert!(held.is_present(), "jj reads the file as deleted");
}

#[test]
fn a_move_that_changes_no_file_is_followed_too() {
    let at = two_checkouts();
    jj(&at.home, |repo| {
        let two = commit_at(repo, &git(&at.home, &["rev-parse", "b"]));
        repo.rewrite_commit(&two)
            .block_on()
            .set_description("two, said better\n")
            .write()
            .block_on()
            .unwrap();
    });
    drop(Session::open(&at.side).unwrap());
    assert_eq!(
        git(&at.side, &["log", "-1", "--format=%s"]),
        "two, said better"
    );
    assert_stands_on_b(&at, &tip(&at, "refs/heads/b"), "");
}

/// `jj op restore`, run in the home checkout: git's refs are kept as they are.
fn restore(home: &Path, before: &ReadonlyRepo) {
    jj(home, |repo| {
        let mut view = before.view().store_view().clone();
        view.git_refs = repo.view().store_view().git_refs.clone();
        view.git_heads = repo.view().store_view().git_heads.clone();
        repo.set_view(view);
    });
}

#[test]
fn a_restore_to_before_jj_knew_the_checkout_is_followed_back() {
    let at = two_checkouts_of(|home, _| drop(Session::open(home).unwrap()));
    let old = tip(&at, "b");
    let before = jj_workspace(&at.home).load_at_head().block_on().unwrap();
    drop(Session::open(&at.side).unwrap());
    rebase_b_onto_main(&at);
    drop(Session::open(&at.side).unwrap());
    write(&at.side, "k", &numbered("1", "edited"));
    restore(&at.home, &before);
    drop(Session::open(&at.side).unwrap());
    assert_stands_on_b(&at, &old, " M k");
    assert!(!at.side.join("new").exists());
}

#[test]
fn a_rebase_undone_before_the_checkout_was_opened_leaves_it_on_its_branch() {
    let at = two_checkouts();
    let old = tip(&at, "b");
    let before = jj_workspace(&at.home).load_at_head().block_on().unwrap();
    rebase_b_onto_main(&at);
    restore(&at.home, &before);
    drop(Session::open(&at.side).unwrap());
    assert_stands_on_b(&at, &old, "");
}

#[test]
fn a_rebase_undone_after_the_checkout_followed_it_is_followed_back() {
    let at = two_checkouts();
    let old = tip(&at, "b");
    let before = jj_workspace(&at.home).load_at_head().block_on().unwrap();
    rebase_b_onto_main(&at);
    drop(Session::open(&at.side).unwrap());
    write(&at.side, "k", &numbered("1", "edited"));
    restore(&at.home, &before);
    drop(Session::open(&at.side).unwrap());
    assert_stands_on_b(&at, &old, " M k");
    assert_eq!(read(&at.side, "f"), numbered("1", "9"));
    assert!(!at.side.join("new").exists());
}

#[test]
fn a_checkout_standing_on_no_branch_is_followed_to_the_commit_alone() {
    let at = two_checkouts();
    git(&at.side, &["checkout", "-q", "--detach"]);
    drop(Session::open(&at.side).unwrap());
    rebase_b_onto_main(&at);
    drop(Session::open(&at.side).unwrap());
    let new = tip(&at, "refs/heads/b");
    assert_eq!(tip(&at, "HEAD"), new);
    assert_eq!(git(&at.side, &["branch", "--show-current"]), "");
    assert_eq!(git(&at.side, &["status", "--porcelain"]), "");
    assert_jj_agrees(&at, &new);
}

#[test]
fn a_verb_that_only_reads_names_where_jj_moved_a_checkout_on_no_branch_and_writes_nothing() {
    let at = two_checkouts();
    git(&at.side, &["checkout", "-q", "--detach"]);
    drop(Session::open(&at.side).unwrap());
    let old = tip(&at, "HEAD");
    rebase_b_onto_main(&at);
    let new = tip(&at, "refs/heads/b");
    let before = state(&at);

    crate::engine::set_access(crate::engine::Access::Reads);
    let view = jj_vcs().open(&at.side).unwrap().view().unwrap();

    assert!(before == state(&at), "a read wrote something");
    assert_eq!(view.on.commit().map(|c| c.as_str()), Some(old.as_str()));
    let said = crate::uncommitted::what_waits(&at.side, &view).unwrap();
    let moved = format!(
        "what it stands on moved without its files from {}, where they stand, to {}",
        &old[..12],
        &new[..12]
    );
    assert!(said.contains(&moved), "{said}");
}

#[test]
fn an_edit_on_the_lines_the_move_changed_refuses_naming_the_file() {
    let at = two_checkouts();
    write(&at.side, "f", &numbered("mine", "9"));
    git(&at.side, &["add", "f"]);
    write(&at.side, "k", &numbered("1", "edited"));
    rebase_b_onto_main(&at);
    let said = refused(&at);
    assert!(said.ends_with(": f"), "{said}");

    git(&at.side, &["stash", "-q"]);
    drop(Session::open(&at.side).unwrap());
    assert_stands_on_b(&at, &tip(&at, "refs/heads/b"), "");
}

#[test]
fn a_file_git_does_not_track_where_the_move_adds_one_refuses_naming_it() {
    let at = two_checkouts();
    write(&at.side, "new", "mine\n");
    rebase_b_onto_main(&at);
    let said = refused(&at);
    assert!(said.contains("overwritten: new."), "{said}");
}

#[test]
fn an_ignored_file_where_the_move_adds_one_refuses_naming_it() {
    let at = two_checkouts();
    std::fs::write(at.home.join(".git/info/exclude"), "new\n").unwrap();
    write(&at.side, "new", "mine\n");
    rebase_b_onto_main(&at);
    assert!(refused(&at).contains("new"));
}

#[test]
fn a_commit_jj_left_in_conflict_refuses_naming_the_file() {
    let at = two_checkouts();
    write(&at.side, "f", &numbered("two", "9"));
    git(&at.side, &["commit", "-q", "--amend", "-am", "two"]);
    rebase_b_onto_main(&at);
    let said = refused(&at);
    assert!(said.contains("in conflict in f;"), "{said}");
}

#[test]
fn a_checkout_that_may_have_stood_on_either_of_two_moved_branches_asks_which() {
    let at = two_checkouts();
    git(&at.side, &["branch", "c"]);
    rebase_b_onto_main(&at);
    let said = refused(&at);
    assert!(said.contains("moved b and c"), "{said}");

    git(&at.side, &["switch", "-q", "b"]);
    drop(Session::open(&at.side).unwrap());
    assert_stands_on_b(&at, &tip(&at, "refs/heads/b"), "");
}

#[test]
fn of_two_moved_branches_the_one_last_switched_to_is_the_checkouts() {
    let at = two_checkouts();
    git(&at.side, &["switch", "-q", "-c", "c"]);
    git(&at.side, &["switch", "-q", "b"]);
    rebase_b_onto_main(&at);
    drop(Session::open(&at.side).unwrap());
    assert_stands_on_b(&at, &tip(&at, "refs/heads/b"), "");
}

#[test]
fn a_move_killed_part_way_is_finished_by_the_next_opening() {
    for head_moved in [false, true] {
        let at = two_checkouts();
        write(&at.side, "k", &numbered("1", "edited"));
        let old = tip(&at, "HEAD");
        rebase_b_onto_main(&at);
        let new = tip(&at, "refs/heads/b");
        let private = PathBuf::from(git(&at.side, &["rev-parse", "--absolute-git-dir"]));
        let note = serde_json::json!({
            "pid": 0,
            "checkout": [{"branch": null, "at": old}, {"branch": "b", "at": new}],
            "moves": [],
            "stops": false,
            "record": null,
        });
        std::fs::write(private.join("rwv-jj-writing"), note.to_string()).unwrap();
        if head_moved {
            git(
                &at.side,
                &["symbolic-ref", "-m", "cut short", "HEAD", "refs/heads/b"],
            );
        }

        jj_vcs().open(&at.side).unwrap();

        assert!(!private.join("rwv-jj-writing").exists());
        assert_stands_on_b(&at, &new, " M k");
        assert_eq!(read(&at.side, "f"), numbered("main", "9"));
    }
}

#[test]
fn a_checkout_jj_never_knew_is_brought_to_its_moved_branch_when_a_verb_opens_it() {
    let at = two_checkouts_of(|_, _| {});
    colocate(&at.home);
    jj(&at.home, |_| {});
    write(&at.side, "k", &numbered("1", "edited"));
    rebase_b_onto_main(&at);

    let view = jj_vcs().open(&at.side).unwrap().view().unwrap();

    let new = tip(&at, "refs/heads/b");
    assert_eq!(view.on.branch().map(|b| b.as_str()), Some("b"));
    assert_eq!(view.on.commit().map(|c| c.as_str()), Some(new.as_str()));
    assert_eq!(git(&at.side, &["status", "--porcelain"]), " M k");
}
