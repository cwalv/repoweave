//! `rwv lock` is written whole or not at all, and `--commit` takes a hand-edited
//! `rwv.toml` in as it stands.

use std::path::{Path, PathBuf};

use crate::common;

use common::{git_in, rwv, PushWorkspace};

const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";

fn two_members() -> PushWorkspace {
    common::build_workspace("proj", &[(APP, "owned"), (LIB, "owned")])
}

fn member(w: &PushWorkspace, repo: &str) -> PathBuf {
    w.workspace.join(repo)
}

fn project(w: &PushWorkspace) -> PathBuf {
    w.workspace.join("projects").join(&w.project_name)
}

fn run(w: &PushWorkspace, args: &[&str]) -> std::process::Output {
    rwv()
        .args(args)
        .current_dir(&w.workspace)
        .output()
        .expect("rwv runs")
}

fn succeeded(out: &std::process::Output) -> String {
    let text = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "expected success:\n{text}");
    text
}

fn refused(out: &std::process::Output) -> String {
    let text = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(!out.status.success(), "expected a refusal:\n{text}");
    text
}

fn commits(w: &PushWorkspace) -> usize {
    git_in(project(w), &["rev-list", "--count", "HEAD"])
        .parse()
        .unwrap()
}

fn manifest(w: &PushWorkspace) -> String {
    std::fs::read_to_string(project(w).join("rwv.toml")).unwrap()
}

fn before_lib_and_from_it(w: &PushWorkspace) -> (String, String) {
    let text = manifest(w);
    let (before, from) = text.split_at(text.find(LIB).unwrap());
    (before.to_owned(), from.to_owned())
}

fn lock_text(w: &PushWorkspace) -> String {
    std::fs::read_to_string(project(w).join("rwv.lock")).unwrap()
}

fn pin_of(w: &PushWorkspace, repo: &str) -> Option<String> {
    let lock: serde_json::Value = serde_json::from_str(&lock_text(w)).unwrap();
    lock["repositories"][repo]["version"]
        .as_str()
        .map(str::to_owned)
}

fn commit_in(dir: &Path, file: &str) -> String {
    std::fs::write(dir.join(file), file).unwrap();
    git_in(dir, &["add", file]);
    git_in(dir, &["commit", "-qm", file]);
    git_in(dir, &["rev-parse", "HEAD"])
}

fn hand_declare_lib_on(w: &PushWorkspace, branch: &str) {
    let edited = manifest(w);
    let lib_section = edited.find(&format!("[repositories.\"{LIB}\"]")).unwrap();
    let (head, tail) = edited.split_at(lib_section);
    let tail = tail.replacen("branch = \"main\"", &format!("branch = \"{branch}\""), 1);
    std::fs::write(project(w).join("rwv.toml"), format!("{head}{tail}")).unwrap();
}

fn lib_with_dev(w: &PushWorkspace) -> String {
    let lib = member(w, LIB);
    git_in(&lib, &["switch", "-q", "-c", "dev"]);
    let tip = commit_in(&lib, "dev-one");
    git_in(&lib, &["push", "-q", "origin", "dev"]);
    git_in(&lib, &["switch", "-q", "main"]);
    tip
}

#[test]
fn every_refusal_is_named_at_once_and_nothing_is_written() {
    let w = two_members();
    hand_declare_lib_on(&w, "dev");
    std::fs::write(member(&w, APP).join("file.txt"), "not committed\n").unwrap();
    git_in(member(&w, APP), &["add", "file.txt"]);
    let before = (commits(&w), manifest(&w), lock_text(&w));

    let text = refused(&run(&w, &["lock", "--commit"]));

    let line = format!("rwv member set-branch {LIB} dev");
    assert!(text.contains(&line), "{text}");
    assert!(text.contains(&format!("{APP}: edits dirty")), "{text}");
    assert_eq!((commits(&w), manifest(&w), lock_text(&w)), before);
    common::assert_on_branch(&member(&w, LIB), "main");
}

#[test]
fn a_hand_declared_branch_goes_in_with_every_other_change_to_the_file() {
    let w = two_members();
    let tip = lib_with_dev(&w);
    hand_declare_lib_on(&w, "dev");
    let hand = format!(
        "{}\n[integrations.vscode-workspace]\nenabled = false\n",
        manifest(&w)
    );
    std::fs::write(project(&w).join("rwv.toml"), hand).unwrap();
    let before = commits(&w);

    let text = succeeded(&run(&w, &["lock", "--commit"]));

    assert_eq!(commits(&w), before + 1, "{text}");
    assert_eq!(pin_of(&w, LIB).as_deref(), Some(tip.as_str()));
    common::assert_on_branch(&member(&w, LIB), "dev");
    let committed = git_in(project(&w), &["show", "HEAD:rwv.toml"]);
    assert!(committed.contains("branch = \"dev\""), "{committed}");
    assert!(committed.contains("vscode-workspace"), "{committed}");
}

#[test]
fn a_hand_removed_member_is_committed_removed_and_its_checkout_is_kept() {
    let w = two_members();
    let edited = {
        let text = manifest(&w);
        let at = text.find(&format!("[repositories.\"{LIB}\"]")).unwrap();
        text[..at].to_owned()
    };
    std::fs::write(project(&w).join("rwv.toml"), edited).unwrap();

    let text = succeeded(&run(&w, &["lock", "--commit"]));

    assert!(!git_in(project(&w), &["show", "HEAD:rwv.toml"]).contains(LIB));
    assert!(!git_in(project(&w), &["show", "HEAD:rwv.lock"]).contains(LIB));
    assert!(
        member(&w, LIB).join(".git").exists(),
        "the checkout was deleted"
    );
    assert!(
        text.contains(&format!("{LIB}: a member removed by hand")),
        "{text}"
    );
}

#[test]
fn a_whole_file_commit_leaves_other_project_edits_out_of_its_commit() {
    let w = two_members();
    let hand = format!(
        "{}\n[integrations.vscode-workspace]\nenabled = false\n",
        manifest(&w)
    );
    std::fs::write(project(&w).join("rwv.toml"), hand).unwrap();
    std::fs::write(project(&w).join("README"), "tracked\n").unwrap();
    git_in(project(&w), &["add", "README"]);
    git_in(project(&w), &["commit", "-qm", "readme"]);
    std::fs::write(project(&w).join("README"), "dirty\n").unwrap();
    commit_in(&member(&w, APP), "app-ahead");
    let before = commits(&w);

    let text = succeeded(&run(&w, &["lock", "--commit"]));

    assert_eq!(commits(&w), before + 1, "{text}");
    assert!(text.contains("README (edited)"), "{text}");
    let committed = git_in(project(&w), &["show", "--name-only", "--format=", "HEAD"]);
    assert!(!committed.contains("README"), "{committed}");
    assert!(git_in(project(&w), &["diff", "--name-only"]).contains("README"));
}

/// Everything `rwv lock --commit` may change of the project.
#[cfg(unix)]
fn stands(w: &PushWorkspace) -> [String; 5] {
    let shown = |of: &str| git_in(project(w), &["show", of]);
    let file = |name: &str| std::fs::read_to_string(project(w).join(name)).unwrap();
    [
        git_in(project(w), &["rev-parse", "HEAD"]),
        shown(":rwv.toml"),
        shown(":rwv.lock"),
        file("rwv.toml"),
        file("rwv.lock"),
    ]
}

#[cfg(unix)]
fn hook(w: &PushWorkspace, name: &str, does: &str) {
    let hook = project(w).join(".git/hooks").join(name);
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    common::write_executable(&hook, format!("#!/bin/sh\n{does}\n"));
}

/// A member ahead of its pin, and a table typed into `rwv.toml` by hand.
#[cfg(unix)]
fn with_work_to_lock() -> (PushWorkspace, String, String) {
    let w = two_members();
    let ahead = commit_in(&member(&w, APP), "app-ahead");
    let typed = manifest(&w) + "\n[workweave]\ncopy = [\".env\"]\n";
    std::fs::write(project(&w).join("rwv.toml"), &typed).unwrap();
    (w, ahead, typed)
}

#[cfg(unix)]
#[test]
fn where_a_hook_refuses_the_commit_the_lock_stays_as_it_was() {
    let (w, _, _) = with_work_to_lock();
    let before = stands(&w);
    hook(&w, "pre-commit", "echo not today >&2; exit 1");

    let said = refused(&run(&w, &["lock", "--commit"]));

    assert!(said.contains("not today"), "{said}");
    assert_eq!(stands(&w), before);
}

/// Killed as git is about to move the branch and once it has.
#[cfg(unix)]
#[test]
fn a_lock_commit_that_is_killed_is_all_there_or_not_at_all_after_the_next_command() {
    use std::os::unix::process::ExitStatusExt;
    for (when, comes) in [("prepared", false), ("committed", true)] {
        let (w, ahead, typed) = with_work_to_lock();
        let before = stands(&w);
        let gits_parent = "\"$(ps -o ppid= -p $PPID | tr -d ' ')\"";
        let kills = common::ends_its_own::ends_its_own(gits_parent, "rwv");
        let once = format!(
            "[ \"$1\" = {when} ] || exit 0\ngrep -q refs/heads/main || exit 0\nrm -f \"$0\"\n{kills}"
        );
        hook(&w, "reference-transaction", &once);

        let out = run(&w, &["lock", "--commit"]);

        let said = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.signal(), Some(9), "{when}: {said}");
        succeeded(&run(&w, &["workweave", "set-disposable", "scratch"]));
        let made = git_in(project(&w), &["log", "--format=%s"]);
        let is_made = made.contains("lock: refresh 1 repo, record rwv.toml");
        assert_eq!(is_made, comes, "{when}: {made}");
        let pinned = git_in(project(&w), &["show", "HEAD:rwv.lock"]);
        assert_eq!(pinned.contains(&ahead), comes, "{when}: {pinned}");
        let committed = git_in(project(&w), &["show", "HEAD:rwv.toml"]);
        assert_eq!(committed.contains(".env"), comes, "{when}: {committed}");
        let [_, _, _, file, lock] = stands(&w);
        assert!(file.contains(typed.trim_end()), "{when}: {file}");
        assert_eq!(lock.trim_end(), pinned, "{when}");
        assert!(comes || lock == before[4], "{when}: {lock}");
    }
}

#[test]
fn a_project_in_no_repository_is_refused_and_gets_no_lock() {
    let w = two_members();
    commit_in(&member(&w, APP), "app-ahead");
    std::fs::rename(project(&w).join(".git"), w._tmp.path().join("git")).unwrap();
    let before = lock_text(&w);

    let said = refused(&run(&w, &["lock"]));

    assert!(said.contains("is not a repository"), "{said}");
    assert_eq!(lock_text(&w), before);
}

/// The lock is no part of what the merge stopped at, and nothing is committed.
#[test]
fn a_lock_alone_is_written_while_a_merge_of_the_project_waits_for_its_commit() {
    let w = two_members();
    let write = |text: &str| std::fs::write(project(&w).join("notes"), text).unwrap();
    let commits_notes = |text: &str| {
        write(text);
        git_in(project(&w), &["add", "notes"]);
        git_in(project(&w), &["commit", "-qm", text]);
    };
    commits_notes("before");
    git_in(project(&w), &["branch", "other"]);
    commits_notes("ours");
    git_in(project(&w), &["switch", "-q", "other"]);
    commits_notes("theirs");
    git_in(project(&w), &["switch", "-q", "main"]);
    let merge = common::git()
        .args(["merge", "-q", "other"])
        .current_dir(project(&w))
        .output()
        .unwrap();
    assert!(!merge.status.success(), "a conflict");
    write("both");
    git_in(project(&w), &["add", "notes"]);
    let ahead = commit_in(&member(&w, APP), "app-ahead");

    succeeded(&run(&w, &["lock"]));

    assert_eq!(pin_of(&w, APP), Some(ahead));
    assert!(project(&w).join(".git/MERGE_HEAD").exists());
    refused(&run(&w, &["lock", "--commit"]));
}

/// Every object of the project's store is looked through, those of the runs
/// that were kept included.
#[test]
fn nothing_of_an_ignored_file_gets_into_the_projects_store() {
    let w = two_members();
    let secret = "a word of the person's alone";
    std::fs::write(project(&w).join(".env"), secret).unwrap();
    let exclude = project(&w).join(".git/info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(exclude, ".env\n").unwrap();
    commit_in(&member(&w, APP), "app-ahead");
    let typed = manifest(&w) + "\n[workweave]\ncopy = [\".env\"]\n";
    std::fs::write(project(&w).join("rwv.toml"), &typed).unwrap();

    succeeded(&run(&w, &["lock", "--commit"]));

    let all = common::git()
        .args(["cat-file", "--batch", "--batch-all-objects"])
        .current_dir(project(&w))
        .output()
        .unwrap();
    let all = String::from_utf8_lossy(&all.stdout);
    assert!(
        all.contains("lock: refresh 1 repo"),
        "the kept texts are here"
    );
    assert!(!all.contains(secret));
}

#[cfg(unix)]
#[cfg(unix)]
#[test]
fn what_the_plan_of_a_lock_leaves_is_named_and_the_run_ends_with_3() {
    let w = two_members();
    let lib = member(&w, LIB);
    commit_in(&lib, "closed.txt");
    let closed = lib.join("closed.txt");
    let mut may = std::fs::metadata(&closed).unwrap().permissions();
    may.set_readonly(true);
    std::fs::set_permissions(&closed, may).unwrap();
    let (before, from) = before_lib_and_from_it(&w);
    let changed = before + &from.replacen("role = \"owned\"", "role = \"reference\"", 1);
    std::fs::write(project(&w).join("rwv.toml"), changed).unwrap();

    let out = run(&w, &["lock", "--commit"]);

    let said = common::cli::describe(&out);
    assert_eq!(out.status.code(), Some(3), "{said}");
    assert!(said.contains("left as it stands"), "{said}");
    assert!(said.contains("closed.txt"), "{said}");
    let committed = git_in(project(&w), &["show", "HEAD:rwv.toml"]);
    assert!(committed.contains("role = \"reference\""), "{committed}");
}

#[test]
fn a_role_changed_by_hand_settles_whether_the_members_files_may_be_written() {
    let w = two_members();
    let file = commit_in(&member(&w, LIB), "a-file");
    let is_readonly = || {
        let of = std::fs::metadata(member(&w, LIB).join("a-file")).unwrap();
        of.permissions().readonly()
    };
    assert!(!is_readonly());
    let (before, lib) = before_lib_and_from_it(&w);
    let changed = before + &lib.replacen("role = \"owned\"", "role = \"reference\"", 1);
    std::fs::write(project(&w).join("rwv.toml"), changed).unwrap();

    let said = succeeded(&run(&w, &["lock", "--commit"]));

    assert!(is_readonly(), "{said}");
    assert_eq!(pin_of(&w, LIB), Some(file), "{said}");
}

#[test]
fn a_url_changed_by_hand_relinks_the_members_branch() {
    let w = two_members();
    let lib = member(&w, LIB);
    let mirror = w._tmp.path().join("mirror.git");
    let (from, to) = (lib.to_str().unwrap(), mirror.to_str().unwrap());
    git_in(w._tmp.path(), &["clone", "-q", "--bare", from, to]);
    let url = common::file_url(&mirror);
    git_in(&lib, &["remote", "add", "mirror", &url]);
    git_in(&lib, &["fetch", "-q", "mirror"]);
    let (before, entry) = before_lib_and_from_it(&w);
    let was = entry.lines().find(|line| line.starts_with("url = "));
    let changed = before + &entry.replacen(was.unwrap(), &format!("url = \"{url}\""), 1);
    std::fs::write(project(&w).join("rwv.toml"), changed).unwrap();
    assert_eq!(git_in(&lib, &["config", "branch.main.remote"]), "origin");

    let said = succeeded(&run(&w, &["lock", "--commit"]));

    let remote = git_in(&lib, &["config", "branch.main.remote"]);
    assert_eq!(remote, "mirror", "{said}");
}
