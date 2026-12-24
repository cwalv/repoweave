use super::engine::Session;
use super::jj_vcs;
use super::moved_elsewhere_tests::jj_command::{commit_at, jj, jj_workspace};
use super::moved_elsewhere_tests::{git, write};
use crate::git::shared::RwvRef;
use jj_lib::object_id::ObjectId as _;
use jj_lib::op_store::RefTarget;
use jj_lib::ref_name::{RefName, WorkspaceName};
use jj_lib::repo::{MutableRepo, Repo as _};
use pollster::FutureExt as _;
use std::path::{Path, PathBuf};

pub(super) struct Pushed {
    _tmp: tempfile::TempDir,
    pub(super) root: PathBuf,
    pub(super) home: PathBuf,
}

/// A clone on `main` with all it holds on its remote, taken in by rwv.
pub(super) fn pushed() -> Pushed {
    let tmp = crate::tempdir().unwrap();
    let root = crate::path_spelling::resolve(tmp.path()).unwrap();
    let home = root.join("home");
    git(&root, &["init", "-q", "--bare", "-b", "main", "origin"]);
    git(&root, &["init", "-q", "-b", "main", "home"]);
    write(&home, "f", "base\n");
    git(&home, &["add", "."]);
    git(&home, &["commit", "-q", "-m", "base"]);
    let origin = root.join("origin");
    let origin = origin.to_str().unwrap();
    git(&home, &["remote", "add", "origin", origin]);
    git(&home, &["push", "-q", "-u", "origin", "main"]);
    sync(&home);
    Pushed {
        _tmp: tmp,
        root,
        home,
    }
}

pub(super) fn sync(dir: &Path) {
    drop(Session::open(dir).unwrap());
}

fn commit(dir: &Path, file: &str, message: &str) -> String {
    write(dir, file, &format!("{message}\n"));
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", message]);
    git(dir, &["rev-parse", "HEAD"])
}

fn alone(dir: &Path) -> Vec<String> {
    let store = jj_vcs().open_store(dir).unwrap();
    let view = store.view().unwrap();
    let held = crate::vcs::held_by_no_remote(&store, &view).unwrap();
    held.iter().map(ToString::to_string).collect()
}

fn operations(home: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for dir in ["op_heads/heads", "op_store/operations", "op_store/views"] {
        for entry in std::fs::read_dir(home.join(".jj/repo").join(dir)).unwrap() {
            found.push(format!("{dir}/{:?}", entry.unwrap().file_name()));
        }
    }
    found.sort();
    found
}

/// Whether jj's log lists `commit` as a head.
fn heads_jjs_log(home: &Path, commit: &str) -> bool {
    let repo = jj_workspace(home).load_at_head().block_on().unwrap();
    let heads = repo.view().heads();
    heads.iter().any(|head| head.hex() == commit)
}

/// `jj commit -m <message>`, where the files hold `text` at `file`, which jj
/// tracks: jj's new working copy stands on what it made, whose id is returned.
pub(super) fn jj_commit(dir: &Path, file: &str, message: &str) -> String {
    write(dir, file, &format!("{message}\n"));
    git(dir, &["add", "."]);
    sync(dir);
    let mut made = String::new();
    jj(dir, |repo| {
        let copy = working_copy(repo);
        let described = repo
            .rewrite_commit(&commit_at(repo, &copy))
            .block_on()
            .set_description(message)
            .write()
            .block_on()
            .unwrap();
        made = described.id().hex();
        let name = WorkspaceName::DEFAULT.to_owned();
        repo.check_out(name, &described).block_on().unwrap();
    });
    made
}

fn working_copy(repo: &MutableRepo) -> String {
    let id = repo.view().get_wc_commit_id(WorkspaceName::DEFAULT);
    id.unwrap().hex()
}

/// `jj new <at>`.
pub(super) fn jj_new(dir: &Path, at: &str) {
    let at = git(dir, &["rev-parse", at]);
    jj(dir, |repo| {
        let name = WorkspaceName::DEFAULT.to_owned();
        let at = commit_at(repo, &at);
        repo.check_out(name, &at).block_on().unwrap();
    });
}

/// `jj bookmark set <name> --allow-backwards -r <to>`.
fn jj_set_bookmark(dir: &Path, name: &str, to: &str) {
    let to = jj_lib::backend::CommitId::try_from_hex(git(dir, &["rev-parse", to])).unwrap();
    jj(dir, |repo| {
        repo.set_local_bookmark_target(RefName::new(name), RefTarget::normal(to));
    });
}

#[test]
fn a_store_with_nothing_but_what_jj_makes_for_itself_holds_nothing_alone() {
    let at = pushed();
    assert_eq!(alone(&at.home), [""; 0]);
    let side = at.root.join("side");
    let name = side.to_str().unwrap();
    git(&at.home, &["worktree", "add", "-q", "--detach", name]);
    sync(&side);
    assert_eq!(alone(&at.home), [""; 0]);
}

#[test]
fn a_commit_made_with_jj_on_no_bookmark_is_named_by_its_ids_and_subject_and_nothing_is_written() {
    let at = pushed();
    let first = jj_commit(&at.home, "one", "first");
    let second = jj_commit(&at.home, "two", "second");
    jj_new(&at.home, "main");
    let before = operations(&at.home);

    let held = alone(&at.home);

    assert_eq!(held.len(), 2, "{held:?}");
    for (line, (id, subject)) in held.iter().zip([(&second, "second"), (&first, "first")]) {
        let repo = jj_workspace(&at.home).load_at_head().block_on().unwrap();
        let change = commit_at(repo.as_ref(), id).change_id().reverse_hex();
        let expected = format!(
            "commit {} on no branch ({}: {subject})",
            &id[..12],
            &change[..12]
        );
        assert_eq!(line, &expected);
    }
    assert_eq!(operations(&at.home), before);
    git(&at.home, &["branch", "kept", &second]);
    assert_eq!(alone(&at.home), ["branch kept"]);
}

#[test]
fn a_commit_made_with_jj_is_held_where_the_store_sits_apart_from_its_checkout() {
    let at = pushed();
    let apart = at.root.join("apart.git");
    let to = format!("--separate-git-dir={}", apart.display());
    git(&at.home, &["init", "-q", &to]);
    assert!(at.home.join(".git").is_file());
    std::fs::remove_dir_all(at.home.join(".jj")).unwrap();
    sync(&at.home);
    assert_eq!(alone(&at.home), [""; 0]);
    let main = git(&at.home, &["rev-parse", "main"]);
    jj(&at.home, |repo| {
        let main = commit_at(repo, &main);
        repo.new_commit(vec![main.id().clone()], main.tree())
            .set_description("made with jj")
            .write()
            .block_on()
            .unwrap();
    });
    let held = alone(&at.home);
    assert!(
        held.len() == 1 && held[0].ends_with(": made with jj)"),
        "{held:?}"
    );
}

#[test]
fn a_commit_abandoned_with_jj_is_not_held() {
    let at = pushed();
    let made = jj_commit(&at.home, "one", "first");
    jj_new(&at.home, "main");
    assert_eq!(alone(&at.home).len(), 1);
    jj(&at.home, |repo| {
        let made = commit_at(repo, &made);
        repo.record_abandoned_commit(&made);
    });
    assert_eq!(alone(&at.home), [""; 0]);
}

#[test]
fn an_empty_commit_with_a_description_is_held_and_one_without_is_not() {
    let at = pushed();
    let write_on_main = |description: &str| {
        let main = git(&at.home, &["rev-parse", "main"]);
        jj(&at.home, |repo| {
            let main = commit_at(repo, &main);
            repo.new_commit(vec![main.id().clone()], main.tree())
                .set_description(description)
                .write()
                .block_on()
                .unwrap();
        });
    };
    write_on_main("");
    assert_eq!(alone(&at.home), [""; 0]);
    write_on_main("a plan");
    let held = alone(&at.home);
    assert!(
        held.len() == 1 && held[0].ends_with(": a plan)"),
        "{held:?}"
    );
}

#[test]
fn undescribed_edits_jj_new_left_behind_are_held() {
    let at = pushed();
    write(&at.home, "f", "edited\n");
    sync(&at.home);
    assert_eq!(alone(&at.home), [""; 0], "the files hold them still");
    jj_new(&at.home, "main");
    let held = alone(&at.home);
    assert!(
        held.len() == 1 && held[0].ends_with(": no description)"),
        "{held:?}"
    );
}

#[test]
fn undescribed_edits_are_not_held_beside_a_commit_of_the_same() {
    let at = pushed();
    write(&at.home, "f", "edited\n");
    sync(&at.home);
    let copy = {
        let session = Session::open(&at.home).unwrap();
        session.wc().unwrap().id().hex()
    };
    jj_new(&at.home, "main");
    let tree = git(&at.home, &["rev-parse", &format!("{copy}^{{tree}}")]);
    let twin = git(
        &at.home,
        &["commit-tree", &tree, "-p", "main", "-m", "the edits"],
    );
    git(
        &at.home,
        &["push", "-q", "origin", &format!("{twin}:refs/heads/edits")],
    );
    git(&at.home, &["fetch", "-q"]);
    assert_eq!(alone(&at.home), [""; 0]);
}

#[test]
fn what_jj_kept_of_a_checkout_that_is_gone_is_held() {
    let at = pushed();
    let side = at.root.join("side");
    let name = side.to_str().unwrap();
    git(&at.home, &["worktree", "add", "-q", "--detach", name]);
    write(&side, "f", "edited\n");
    sync(&side);
    assert_eq!(alone(&at.home), [""; 0]);
    std::fs::remove_dir_all(&side).unwrap();
    let held = alone(&at.home);
    assert!(
        held.len() == 1 && held[0].ends_with(": no description)"),
        "{held:?}"
    );
}

#[test]
fn a_commit_only_rwvs_log_reaches_is_held_and_the_logs_own_is_not() {
    let at = pushed();
    let made = jj_commit(&at.home, "one", "first");
    jj_new(&at.home, "main");
    let tree = git(&at.home, &["rev-parse", "main^{tree}"]);
    let entry = git(
        &at.home,
        &["commit-tree", &tree, "-p", &made, "-m", "entry"],
    );
    git(
        &at.home,
        &["update-ref", &format!("{}e1", RwvRef::Log.prefix()), &entry],
    );
    let held = alone(&at.home);
    assert!(held.len() == 1 && held[0].ends_with(": first)"), "{held:?}");
}

#[test]
fn every_one_of_several_latest_operations_is_read_and_they_stay_as_they_are() {
    let at = pushed();
    let main = git(&at.home, &["rev-parse", "main"]);
    let base = jj_workspace(&at.home).load_at_head().block_on().unwrap();
    for subject in ["one side", "other side"] {
        let mut tx = base.start_transaction();
        let main = commit_at(tx.repo(), &main);
        tx.repo_mut()
            .new_commit(vec![main.id().clone()], main.tree())
            .set_description(subject)
            .write()
            .block_on()
            .unwrap();
        tx.commit(subject).block_on().unwrap();
    }
    let before = operations(&at.home);
    let held = alone(&at.home).join("\n");
    assert!(
        held.contains("one side") && held.contains("other side"),
        "{held}"
    );
    assert_eq!(operations(&at.home), before);
}

#[test]
fn what_git_amended_reset_or_deleted_leaves_jjs_log_and_is_not_held() {
    let at = pushed();
    let amended = commit(&at.home, "one", "amended away");
    sync(&at.home);
    git(&at.home, &["commit", "-q", "--amend", "-m", "one"]);
    sync(&at.home);
    let below = commit(&at.home, "two", "reset away");
    let reset = commit(&at.home, "three", "reset away too");
    sync(&at.home);
    git(&at.home, &["reset", "-q", "--hard", "HEAD~2"]);
    sync(&at.home);
    git(&at.home, &["switch", "-q", "-c", "topic"]);
    let deleted = commit(&at.home, "four", "on a deleted branch");
    sync(&at.home);
    git(&at.home, &["switch", "-q", "main"]);
    git(&at.home, &["branch", "-q", "-D", "topic"]);
    sync(&at.home);
    git(&at.home, &["push", "-q", "origin", "main"]);

    for gone in [&amended, &below, &reset, &deleted] {
        assert!(!heads_jjs_log(&at.home, gone), "jj still lists {gone}");
    }
    assert_eq!(alone(&at.home), [""; 0]);
}

#[test]
fn a_branch_git_moved_back_that_no_checkout_is_on_is_still_listed_where_it_stands() {
    let at = pushed();
    git(&at.home, &["switch", "-q", "-c", "topic"]);
    let stays = commit(&at.home, "one", "stays");
    let gone = commit(&at.home, "two", "goes");
    git(&at.home, &["switch", "-q", "main"]);
    sync(&at.home);
    git(&at.home, &["branch", "-q", "-f", "topic", &stays]);
    sync(&at.home);
    assert!(!heads_jjs_log(&at.home, &gone));
    assert!(heads_jjs_log(&at.home, &stays));
    assert_eq!(alone(&at.home), ["branch topic"]);
}

#[test]
fn a_commit_git_moved_a_branch_off_goes_and_one_jj_moved_a_bookmark_off_stays() {
    let at = pushed();
    let mut left = Vec::new();
    for branch in ["by-git", "by-jj"] {
        git(&at.home, &["switch", "-q", "-c", branch, "main"]);
        left.push(commit(&at.home, branch, &format!("left {branch}")));
    }
    git(&at.home, &["switch", "-q", "main"]);
    sync(&at.home);

    jj_set_bookmark(&at.home, "by-jj", "main");
    git(&at.home, &["branch", "-q", "-f", "by-git", "main"]);
    for _ in 0..2 {
        let held = alone(&at.home);
        assert!(
            held.len() == 1 && held[0].ends_with(": left by-jj)"),
            "{held:?}"
        );
        sync(&at.home);
    }
    assert!(!heads_jjs_log(&at.home, &left[0]));
    assert!(heads_jjs_log(&at.home, &left[1]));
}

#[test]
fn work_made_with_jj_on_a_commit_git_let_go_keeps_both_in_the_log() {
    let at = pushed();
    commit(&at.home, "one", "let go");
    sync(&at.home);
    jj_commit(&at.home, "two", "on top");
    jj_new(&at.home, "main~1");
    git(&at.home, &["branch", "-q", "-f", "main", "main~1"]);
    sync(&at.home);
    let held = alone(&at.home).join("\n");
    assert!(
        held.contains(": on top)") && held.contains(": let go)"),
        "{held}"
    );
}

#[test]
fn a_commit_amended_since_jj_last_looked_is_not_held_and_nothing_is_written() {
    let at = pushed();
    commit(&at.home, "one", "first said");
    sync(&at.home);
    git(&at.home, &["commit", "-q", "--amend", "-m", "one"]);
    git(&at.home, &["push", "-q", "origin", "main"]);
    let before = operations(&at.home);
    assert_eq!(alone(&at.home), [""; 0]);
    assert_eq!(operations(&at.home), before);
}

#[test]
fn a_commit_amended_in_a_checkout_that_another_took_in_first_goes_when_its_own_opens() {
    let at = pushed();
    let side = at.root.join("side");
    let name = side.to_str().unwrap();
    git(&at.home, &["worktree", "add", "-q", "-b", "b", name]);
    let amended = commit(&side, "one", "first said");
    sync(&side);
    git(&side, &["commit", "-q", "--amend", "-m", "one"]);
    git(&side, &["push", "-q", "origin", "b"]);
    sync(&at.home);
    assert_eq!(alone(&at.home), [""; 0]);
    sync(&side);
    assert!(!heads_jjs_log(&at.home, &amended));
    assert_eq!(alone(&at.home), [""; 0]);
}

#[test]
fn a_commit_git_let_go_that_jj_was_told_to_show_again_is_held() {
    let at = pushed();
    let back = commit(&at.home, "one", "wanted after all");
    sync(&at.home);
    git(&at.home, &["reset", "-q", "--hard", "HEAD~1"]);
    sync(&at.home);
    assert_eq!(alone(&at.home), [""; 0]);
    jj(&at.home, |repo| {
        let back = commit_at(repo, &back);
        repo.add_head(&back).block_on().unwrap();
    });
    let held = alone(&at.home);
    assert!(
        held.len() == 1 && held[0].ends_with(": wanted after all)"),
        "{held:?}"
    );
}

#[test]
fn edits_rwv_carried_that_git_then_committed_with_more_are_not_held() {
    let at = pushed();
    write(&at.home, "f", "edited\n");
    sync(&at.home);
    write(&at.home, "f", "edited more\n");
    git(&at.home, &["commit", "-q", "-a", "-m", "the edits"]);
    sync(&at.home);
    git(&at.home, &["push", "-q", "origin", "main"]);
    assert_eq!(alone(&at.home), [""; 0]);
}

#[test]
fn a_commit_amended_with_edits_rwv_carried_leaves_neither_behind() {
    let at = pushed();
    let amended = commit(&at.home, "one", "first said");
    write(&at.home, "f", "edited\n");
    sync(&at.home);
    write(&at.home, "f", "edited more\n");
    git(&at.home, &["commit", "-q", "-a", "--amend", "-m", "one"]);
    git(&at.home, &["push", "-q", "origin", "main"]);
    assert_eq!(alone(&at.home), [""; 0]);
    sync(&at.home);
    assert!(!heads_jjs_log(&at.home, &amended));
    assert_eq!(alone(&at.home), [""; 0]);
}

#[test]
fn edits_rwv_carried_that_git_then_committed_as_they_were_are_not_held() {
    let at = pushed();
    write(&at.home, "f", "edited\n");
    sync(&at.home);
    git(&at.home, &["commit", "-q", "-a", "-m", "the edits"]);
    sync(&at.home);
    git(&at.home, &["push", "-q", "origin", "main"]);
    assert_eq!(alone(&at.home), [""; 0]);
}
