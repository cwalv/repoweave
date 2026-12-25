//! `rwv workweave delete` weighs
//! every checkout it destroys, not only the members the primary weave's
//! manifest names.
//!
//! The workweave directory is removed whole, so a checkout under it that no
//! member covers goes with it: a member replay dropped but could not prune, or
//! one the workweave added that the primary has not taken. Its uncommitted
//! work is waived by `--discard-uncommitted` and its unmerged commits by
//! `--discard-unlanded`, exactly as a member's are. Delete refuses
//! when one hosts another tree's worktree, unregisters it from the clone it
//! links into, and retires the seat's branch there, as it does for a member;
//! `land --retire` weighs it the same way before deleting the seat.

use std::path::{Path, PathBuf};
use std::process::Output;

use repoweave::refusal::RefusalKind;

use crate::common::{self, cli};

const PROJECT: &str = "app";
const LIB: &str = "local/owner/lib";
const EXTRA: &str = "local/owner/extra";
const ADDED: &str = "local/owner/added";

struct Weave {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    upstream: PathBuf,
}

impl Weave {
    fn url(&self, name: &str) -> String {
        common::file_url(self.upstream.join(name))
    }

    fn seat(&self, name: &str) -> PathBuf {
        succeed(
            &self.root,
            &["workweave", "create", "--project", PROJECT, name],
        );
        self.root
            .parent()
            .unwrap()
            .join(".workweaves")
            .join(format!("{PROJECT}--{name}"))
    }
}

fn project_dir(workspace: &Path) -> PathBuf {
    workspace.join("projects").join(PROJECT)
}

fn upstream_repo(upstream: &Path, name: &str) {
    let repo = upstream.join(name);
    std::fs::create_dir_all(&repo).unwrap();
    common::git_in(&repo, &["init", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "init\n").unwrap();
    common::git_in(&repo, &["add", "."]);
    common::git_in(&repo, &["commit", "-m", "initial"]);
}

fn run(dir: &Path, args: &[&str]) -> Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

fn succeed(dir: &Path, args: &[&str]) {
    let out = run(dir, args);
    assert!(
        out.status.success(),
        "rwv {args:?} in {} failed:\nstdout:\n{}\nstderr:\n{}",
        dir.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn commit_all(workspace: &Path, message: &str) {
    let project = project_dir(workspace);
    common::git_in(&project, &["add", "rwv.toml", "rwv.lock"]);
    if !common::git_in(&project, &["status", "--porcelain", "--untracked-files=no"]).is_empty() {
        common::commit_staged(&project, message);
    }
}

/// A primary weave whose project names `lib` and `extra`, both owned.
fn weave() -> Weave {
    let tmp = common::tempdir().unwrap();
    let root = tmp.path().join("ws");
    std::fs::create_dir_all(root.join("projects")).unwrap();
    let upstream = tmp.path().join("upstream").join("owner");
    for name in ["lib", "extra", "added"] {
        upstream_repo(&upstream, name);
    }
    common::git_in(
        tmp.path(),
        &[
            "clone",
            &common::file_url(upstream.join("lib")),
            &common::under(&root, LIB).to_string_lossy(),
        ],
    );
    let project = project_dir(&root);
    std::fs::create_dir_all(&project).unwrap();
    common::git_in(&project, &["init", "-b", "main"]);
    common::record_trunk(&project);
    common::set_up_lock_driver(&project);
    std::fs::write(project.join(".gitignore"), "*.code-workspace\ngita/\n").unwrap();
    std::fs::write(
        project.join("rwv.toml"),
        format!(
            "history = \"linear\"\n[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \"{}\"\nbranch = \"main\"\nrole = \"owned\"\n",
            common::file_url(upstream.join("lib"))
        ),
    )
    .unwrap();
    std::fs::write(root.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    common::pin_every_member(&root);
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["commit", "-m", "initial"]);
    let weave = Weave {
        _tmp: tmp,
        root,
        upstream,
    };
    succeed(
        &weave.root,
        &["member", "add", &weave.url("extra"), "--role", "owned"],
    );
    succeed(&weave.root, &["lock"]);
    commit_all(&weave.root, "add extra");
    weave
}

/// A seat whose checkout of `extra` holds untracked work, after the primary
/// dropped `extra` and the seat pulled the drop: replay refused to prune the
/// checkout, so it sits in the seat with no manifest naming it.
fn seat_with_a_stranded_dirty_checkout(weave: &Weave) -> PathBuf {
    let s1 = weave.seat("s1");
    succeed(&weave.root, &["member", "remove", EXTRA]);
    succeed(&weave.root, &["lock"]);
    commit_all(&weave.root, "drop extra");
    std::fs::write(common::under(&s1, EXTRA).join("scratch.txt"), "untracked\n").unwrap();
    let pulled = run(&s1, &["land"]);
    assert_eq!(
        pulled.status.code(),
        Some(1),
        "the pull must leave the checkout stranded:\n{}",
        String::from_utf8_lossy(&pulled.stderr)
    );
    s1
}

fn delete(weave: &Weave, flags: &[&str]) -> Output {
    let mut args = vec!["workweave", "delete", "--project", PROJECT, "s1"];
    args.extend_from_slice(flags);
    run(&weave.root, &args)
}

fn assert_refused_with_the_work_intact(out: &Output, s1: &Path, token: &str, listed: &str) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        std::fs::read_to_string(common::under(s1, EXTRA).join("scratch.txt")).ok(),
        Some("untracked\n".to_owned()),
        "the untracked work must survive the refused delete:\n{stderr}"
    );
    assert!(project_dir(s1).join("rwv.toml").is_file(), "{stderr}");
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains(&format!("\n\nrwv explain {token}\n")),
        "expected the {token} route:\n{stderr}"
    );
    assert!(stderr.contains(listed), "expected {listed:?}:\n{stderr}");
}

const OUTSIDE: &str = "(not a manifest member)";

#[test]
fn delete_refuses_over_untracked_work_in_a_checkout_no_member_covers() {
    let weave = weave();
    let s1 = seat_with_a_stranded_dirty_checkout(&weave);

    let out = delete(&weave, &[]);
    assert_refused_with_the_work_intact(
        &out,
        &s1,
        "edits",
        &format!("rwv workweave delete: {EXTRA}: edits dirty {OUTSIDE}\n    scratch.txt\n"),
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("commit your edits, or set them aside"),
        "the refusal must print the state's choice"
    );
    assert!(
        stderr.contains("    rwv workweave delete s1 --project app --discard-uncommitted\n"),
        "the refusal must offer the delete that waives the loss as a form of the state's choice:\n{stderr}"
    );
    assert!(
        !stderr.contains("deletes the workweave with these uncommitted changes in it"),
        "the waiver is a choice in the table, not a note line beside it:\n{stderr}"
    );
}

/// Each line the refusal prints for a checkout no member covers, a template
/// with a `<placeholder>` aside, runs as printed from the weave, and the last
/// of them deletes the workweave.
#[test]
fn the_lines_printed_over_untracked_work_in_an_unnamed_checkout_run_as_printed() {
    let weave = weave();
    let s1 = seat_with_a_stranded_dirty_checkout(&weave);

    let out = delete(&weave, &[]);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let printed: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("rwv ") || line.starts_with("git "))
        .filter(|line| !line.contains('<'))
        .filter(|line| {
            !line.starts_with("rwv explain") && !line.starts_with("rwv workweave delete: ")
        })
        .collect();
    assert!(!printed.is_empty(), "{stderr}");
    for line in printed {
        assert!(!line.contains(OUTSIDE), "{line}");
        let mut command = crate::common::cleared_env::command("sh");
        command.args(["-c", line]).current_dir(&weave.root);
        for var in common::GIT_ENV_VARS {
            command.env_remove(var);
        }
        command
            .envs(common::git_config_env(&[]))
            .env("PATH", common::path_finding_this_rwv());
        let ran = command.output().unwrap();
        assert!(
            ran.status.success(),
            "{line}: {}{}",
            String::from_utf8_lossy(&ran.stdout),
            String::from_utf8_lossy(&ran.stderr)
        );
    }
    assert!(!s1.exists());
}

#[test]
fn discard_uncommitted_waives_the_unlisted_checkout_too() {
    let weave = weave();
    let s1 = seat_with_a_stranded_dirty_checkout(&weave);

    let out = delete(&weave, &["--discard-uncommitted"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!s1.exists());
}

/// The seat adds a member the primary has never had and commits in it: the
/// branch holding those commits has not landed, so the delete removes the
/// workweave and keeps the branch, and `branch delete --discard-unlanded` is the
/// consent that backs it up and deletes it.
#[test]
fn delete_keeps_the_branch_of_a_member_only_the_workweave_names() {
    let weave = weave();
    let s1 = weave.seat("s1");
    succeed(
        &s1,
        &["member", "add", &weave.url("added"), "--role", "owned"],
    );
    succeed(&s1, &["lock"]);
    commit_all(&s1, "add added");
    let added = common::under(&s1, ADDED);
    std::fs::write(added.join("work.txt"), "work\n").unwrap();
    common::git_in(&added, &["add", "work.txt"]);
    common::git_in(&added, &["commit", "-m", "work"]);
    let work = common::git_in(&added, &["rev-parse", "HEAD"]);

    let out = delete(&weave, &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert!(
        stderr.contains(&format!("left: {ADDED} app--s1: unlanded")),
        "{stderr}"
    );
    assert!(!s1.exists());
    let clone = common::under(&weave.root, ADDED);
    assert_eq!(common::git_in(&clone, &["rev-parse", "app--s1"]), work);

    succeed(
        &weave.root,
        &[
            "branch",
            "delete",
            "app--s1",
            "--project",
            PROJECT,
            "--discard-unlanded",
        ],
    );
    assert!(
        !branch_exists(&clone, "app--s1"),
        "the discard consents to losing the commits the branch holds"
    );
}

/// A clone placed in the workweave by hand, with a commit of its own: it is its
/// own store and no remote has the commit, so no restore point written there could
/// keep it, and no waiver consents to losing it.
#[test]
fn delete_refuses_over_a_commit_in_a_clone_no_baseline_holds() {
    let weave = weave();
    let s1 = weave.seat("s1");
    let stray = common::under(&s1, "local/owner/stray");
    common::git_in(
        &s1,
        &["clone", &weave.url("added"), &stray.to_string_lossy()],
    );
    std::fs::write(stray.join("only-here.txt"), "only here\n").unwrap();
    common::git_in(&stray, &["add", "only-here.txt"]);
    common::git_in(&stray, &["commit", "-m", "only here"]);

    for flags in [
        &[][..],
        &["--discard-uncommitted", "--discard-unlanded"][..],
    ] {
        let out = delete(&weave, flags);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stray.join("only-here.txt").is_file(), "{stderr}");
        assert!(!out.status.success(), "{stderr}");
        assert!(
            stderr.contains("\n\nrwv explain standalone-in-workweave\n")
                && stderr.contains(&format!("local/owner/stray {OUTSIDE}: main (1 commit(s))")),
            "{stderr}"
        );
    }
}

#[test]
fn delete_names_an_unlisted_clone_that_does_not_open_and_goes_once_it_is_moved_out() {
    let weave = weave();
    let s1 = weave.seat("s1");
    let stray = common::under(&s1, "local/owner/stray");
    common::git_in(
        &s1,
        &["clone", &weave.url("added"), &stray.to_string_lossy()],
    );
    std::fs::write(stray.join(".git/HEAD"), "no head\n").unwrap();

    let out = delete(&weave, &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    for part in [
        "local/owner/stray is a checkout the manifest does not name, and it does not open",
        "move it out of the workweave",
    ] {
        assert!(stderr.contains(part), "{part}:\n{stderr}");
    }
    assert!(stray.join("README.md").is_file(), "{stderr}");

    let out_of_the_way = weave.root.parent().unwrap().join("moved-out");
    std::fs::rename(&stray, &out_of_the_way).unwrap();
    let out = delete(&weave, &[]);
    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(!s1.exists());
    assert!(out_of_the_way.join("README.md").is_file());
}

#[test]
fn doctor_offers_no_verb_for_an_unlisted_clone_that_does_not_read_until_it_does() {
    let weave = weave();
    let s1 = weave.seat("s1");
    let strays = [
        common::under(&weave.root, "local/owner/stray"),
        common::under(&weave.root, "elsewhere/owner/stray"),
        common::under(&s1, "local/owner/stray"),
    ];
    for stray in &strays {
        let at = stray.to_string_lossy();
        common::git_in(&s1, &["clone", &weave.url("added"), &at]);
        std::fs::write(stray.join(".git/HEAD"), "no head\n").unwrap();
    }
    let doctor = || cli::describe(&run(&weave.root, &["doctor", "--all"]));
    let offers = |told: &str| told.matches("/stray --delete`").count();

    let told = doctor();
    for stray in &strays {
        let named = format!("{}: a clone no rwv.toml here lists", stray.display());
        assert!(common::says(&told, &named), "{named}:\n{told}");
    }
    assert_eq!(offers(&told), 0, "{told}");

    for stray in &strays {
        std::fs::write(stray.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    }
    let told = doctor();
    assert_eq!(offers(&told), strays.len(), "{told}");
    succeed(
        &weave.root,
        &["member", "remove", "local/owner/stray", "--delete"],
    );
    assert!(!strays[0].exists());
}

/// Control: what is outside the manifest and holds nothing does not block.
#[test]
fn a_clean_unlisted_checkout_does_not_block_delete() {
    let weave = weave();
    let s1 = weave.seat("s1");
    succeed(&weave.root, &["member", "remove", EXTRA]);
    succeed(&weave.root, &["lock"]);
    commit_all(&weave.root, "drop extra");
    assert!(common::under(&s1, EXTRA).is_dir());

    succeed(
        &weave.root,
        &["workweave", "delete", "--project", PROJECT, "s1"],
    );
    assert!(!s1.exists());
}

/// Control: a delete with every checkout a member behaves as before, clean
/// or dirty.
#[test]
fn a_delete_with_only_members_is_unchanged() {
    let weave = weave();
    let s1 = weave.seat("s1");
    std::fs::write(common::under(&s1, LIB).join("scratch.txt"), "untracked\n").unwrap();

    let out = delete(&weave, &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "rwv workweave delete: {LIB}: edits dirty\n    scratch.txt\n"
        )) && !stderr.contains(OUTSIDE),
        "{stderr}"
    );

    std::fs::remove_file(common::under(&s1, LIB).join("scratch.txt")).unwrap();
    succeed(
        &weave.root,
        &["workweave", "delete", "--project", PROJECT, "s1"],
    );
    assert!(!s1.exists());
}

fn worktree_list(store: &Path) -> String {
    common::git_in(store, &["worktree", "list", "--porcelain"])
}

fn branch_exists(store: &Path, branch: &str) -> bool {
    !common::git_in(store, &["branch", "--list", branch]).is_empty()
}

fn registers(store: &Path, checkout: &Path) -> bool {
    let checkout = repoweave::path_spelling::resolve(checkout).unwrap_or(checkout.to_path_buf());
    worktree_list(store)
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .any(|listed| {
            let listed = Path::new(listed);
            repoweave::path_spelling::resolve(listed).unwrap_or(listed.to_path_buf()) == checkout
        })
}

/// A clone placed in the workweave by hand that other worktrees link into:
/// removing the workweave would orphan them, and no waiver consents to that.
#[test]
fn delete_refuses_when_an_unlisted_checkout_hosts_a_foreign_worktree_even_with_waivers() {
    let weave = weave();
    let s1 = weave.seat("s1");
    let stray = common::under(&s1, "local/owner/stray");
    common::git_in(
        &s1,
        &["clone", &weave.url("added"), &stray.to_string_lossy()],
    );
    let foreign = weave.root.parent().unwrap().join("foreign");
    common::git_in(
        &stray,
        &[
            "worktree",
            "add",
            "-b",
            "foreign",
            &foreign.to_string_lossy(),
        ],
    );

    let out = delete(&weave, &["--discard-uncommitted", "--discard-unlanded"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("\n\nrwv explain standalone-in-workweave\n")
            && stderr.contains(&format!(
                "local/owner/stray {OUTSIDE}: checkout is itself a canonical store with 1 \
                 dependent linked checkout(s):"
            )),
        "{stderr}"
    );
    assert!(stray.join(".git").is_dir(), "{stderr}");
    common::git_in(&foreign, &["status"]);
}

/// The primary dropped a member the seat still has checked out: delete takes
/// the checkout's registration and the seat's branch out of the clone the
/// primary keeps, as it does for a member.
#[test]
fn delete_unregisters_a_dropped_members_checkout_and_retires_its_branch() {
    let weave = weave();
    let s1 = weave.seat("s1");
    let checkout = common::under(&s1, EXTRA);
    let clone = common::under(&weave.root, EXTRA);
    succeed(&weave.root, &["member", "remove", EXTRA]);
    succeed(&weave.root, &["lock"]);
    commit_all(&weave.root, "drop extra");
    assert!(registers(&clone, &checkout) && branch_exists(&clone, "app--s1"));

    succeed(
        &weave.root,
        &["workweave", "delete", "--project", PROJECT, "s1"],
    );

    assert!(!s1.exists());
    assert!(
        !worktree_list(&clone).contains("app--s1"),
        "{}",
        worktree_list(&clone)
    );
    assert!(!branch_exists(&clone, "app--s1"));
}

/// A member only the seat added has its clone in the primary. Deleting the
/// seat with `--discard-unlanded` deletes the branch, which holds nothing the
/// clone lacks, so the primary can then remove the clone.
#[test]
fn delete_releases_the_primary_clone_of_a_member_only_the_workweave_added() {
    let weave = weave();
    let s1 = weave.seat("s1");
    succeed(
        &s1,
        &["member", "add", &weave.url("added"), "--role", "owned"],
    );
    succeed(&s1, &["lock"]);
    commit_all(&s1, "add added");
    let clone = common::under(&weave.root, ADDED);
    assert!(registers(&clone, &common::under(&s1, ADDED)));

    succeed(
        &weave.root,
        &[
            "workweave",
            "delete",
            "--project",
            PROJECT,
            "s1",
            "--discard-uncommitted",
            "--discard-unlanded",
        ],
    );

    assert!(!s1.exists());
    assert!(
        !worktree_list(&clone).contains("app--s1"),
        "{}",
        worktree_list(&clone)
    );
    assert!(!branch_exists(&clone, "app--s1"));
    succeed(&weave.root, &["member", "remove", ADDED, "--delete"]);
    assert!(!clone.exists());
}

/// `land --retire` weighs a checkout its manifest does not name before it
/// deletes the seat, as it weighs a member.
#[test]
fn retire_refuses_over_untracked_work_in_a_checkout_no_member_covers() {
    let weave = weave();
    let s1 = weave.seat("s1");
    let stray = common::under(&s1, "local/owner/stray");
    common::git_in(
        &s1,
        &["clone", &weave.url("added"), &stray.to_string_lossy()],
    );
    std::fs::write(stray.join("scratch.txt"), "untracked\n").unwrap();

    let out = run(&s1, &["land", "--retire"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        std::fs::read_to_string(stray.join("scratch.txt")).ok(),
        Some("untracked\n".to_owned()),
        "the untracked work must survive the refused retire:\n{stderr}"
    );
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.ends_with("\n\nrwv explain edits\n")
            && stderr.contains(&format!(
                "rwv land: local/owner/stray: edits dirty {OUTSIDE}\n    scratch.txt\n"
            )),
        "{stderr}"
    );
}

/// The seat's root holds entries nothing declares: a notes file and a
/// directory.
/// `status.showUntrackedFiles = no` hides a file from the person's own
/// `git status`; what deletes a checkout is told of it all the same.
#[test]
fn nothing_deletes_an_untracked_file_that_git_is_told_not_to_show() {
    let weave = weave();
    let s1 = weave.seat("s1");
    let clone = common::under(&weave.root, LIB);
    common::git_in(&clone, &["config", "status.showUntrackedFiles", "no"]);
    let seated = common::under(&s1, LIB).join("notes.txt");
    std::fs::write(&seated, "mine\n").unwrap();

    for out in [delete(&weave, &[]), run(&s1, &["land", "--retire"])] {
        let said = cli::describe(&out);
        assert_eq!(out.status.code(), Some(1), "{said}");
        assert!(said.contains("notes.txt"), "{said}");
        assert!(seated.exists(), "{said}");
    }

    std::fs::remove_file(&seated).unwrap();
    let out = delete(&weave, &[]);
    assert!(out.status.success(), "{}", cli::describe(&out));
    let kept = clone.join("notes.txt");
    std::fs::write(&kept, "mine\n").unwrap();
    let out = run(&weave.root, &["member", "remove", LIB, "--delete"]);
    let said = cli::describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("notes.txt"), "{said}");
    assert!(kept.exists(), "{said}");
}

fn seat_root_holds_notes(weave: &Weave) -> PathBuf {
    let s1 = weave.seat("s1");
    std::fs::write(s1.join("NOTES.md"), "mine\n").unwrap();
    std::fs::create_dir_all(s1.join("scratch")).unwrap();
    std::fs::write(s1.join("scratch").join("results.csv"), "1\n").unwrap();
    s1
}

fn refused_unrecognized(out: &Output) -> String {
    cli::refused(out, RefusalKind::UnrecognizedRootEntries)
}

#[test]
fn delete_refuses_root_entries_nothing_declares_and_the_flag_removes_them() {
    let weave = weave();
    let s1 = seat_root_holds_notes(&weave);

    let stderr = refused_unrecognized(&delete(&weave, &[]));
    assert!(stderr.contains("NOTES.md, scratch"), "{stderr}");
    assert!(
        stderr.contains("rwv workweave delete s1 --project app --discard-unrecognized"),
        "{stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(s1.join("NOTES.md")).ok(),
        Some("mine\n".to_owned()),
        "a refused delete removes nothing"
    );
    assert!(project_dir(&s1).join("rwv.toml").is_file());

    let out = delete(&weave, &["--discard-unrecognized"]);
    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(!s1.exists());
}

#[test]
fn retire_lands_then_refuses_root_entries_nothing_declares_and_continue_with_the_flag_retires() {
    let weave = weave();
    let s1 = seat_root_holds_notes(&weave);
    let lib = common::under(&s1, LIB);
    std::fs::write(lib.join("landed.txt"), "landed\n").unwrap();
    common::git_in(&lib, &["add", "landed.txt"]);
    common::git_in(&lib, &["commit", "-qm", "seat work"]);

    let stderr = refused_unrecognized(&run(&s1, &["land", "--retire"]));
    assert!(stderr.contains("the landing is done"), "{stderr}");
    assert!(
        stderr.contains("rwv land --continue --discard-unrecognized"),
        "{stderr}"
    );
    assert!(s1.join("NOTES.md").exists(), "the seat stays");
    assert!(
        common::under(&weave.root, LIB).join("landed.txt").exists(),
        "the landing completed"
    );

    let out = run(&s1, &["land", "--continue", "--discard-unrecognized"]);
    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(!s1.exists());
}

/// A seat whose checkout of `lib` was a full clone until `doctor --fix` moved
/// it aside, with an edit in it that git does not list.
fn seat_with_a_clone_moved_aside(weave: &Weave) -> (PathBuf, PathBuf) {
    let s1 = weave.seat("s1");
    let lib = common::under(&s1, LIB);
    std::fs::remove_dir_all(&lib).unwrap();
    let lib_spelled = lib.to_string_lossy();
    common::git_in(&s1, &["clone", "-q", &weave.url("lib"), &lib_spelled]);
    common::git_in(&lib, &["update-index", "--skip-worktree", "README.md"]);
    std::fs::write(lib.join("README.md"), "only here\n").unwrap();
    succeed(&s1, &["doctor", "--fix"]);
    let aside = lib.with_file_name(".lib.rwv-replaced");
    assert!(aside.join("README.md").is_file());
    (s1, aside)
}

#[test]
fn delete_refuses_over_a_clone_doctor_moved_aside_until_it_is_removed() {
    let weave = weave();
    let (s1, aside) = seat_with_a_clone_moved_aside(&weave);

    let stderr = refused_unrecognized(&delete(&weave, &[]));

    assert_eq!(
        common::read_normalized(aside.join("README.md")),
        "only here\n",
        "{stderr}"
    );
    assert!(!stderr.contains("set-disposable"), "{stderr}");
    let advised = common::advised_command(&stderr, "rm -rf");
    let removed = common::cleared_env::command("sh")
        .args(["-c", &advised])
        .status()
        .unwrap();
    assert!(removed.success(), "{advised}");
    assert!(!aside.exists(), "{advised}");
    let out = delete(&weave, &[]);
    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(!s1.exists());
}

#[test]
fn retire_refuses_over_a_clone_doctor_moved_aside_and_continue_with_the_flag_retires() {
    let weave = weave();
    let (s1, aside) = seat_with_a_clone_moved_aside(&weave);

    let stderr = refused_unrecognized(&run(&s1, &["land", "--retire"]));

    assert!(stderr.contains("the landing is done"), "{stderr}");
    assert!(aside.join("README.md").is_file(), "{stderr}");
    let out = run(&s1, &["land", "--continue", "--discard-unrecognized"]);
    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(!s1.exists());
}

/// What is set aside in the clone goes with it, so no line offers to.
#[test]
fn an_edit_in_a_clone_moved_aside_is_never_offered_to_be_set_aside_there() {
    let weave = weave();
    let (s1, aside) = seat_with_a_clone_moved_aside(&weave);
    std::fs::write(aside.join("untracked.txt"), "only here\n").unwrap();

    for out in [delete(&weave, &[]), run(&s1, &["land", "--retire"])] {
        let said = cli::describe(&out);
        assert!(!out.status.success(), "{said}");
        assert!(said.contains("untracked.txt"), "{said}");
        assert!(said.contains("commit your edits"), "{said}");
        assert!(!said.contains("stash"), "{said}");
        assert!(!said.contains("or set them aside"), "{said}");
    }
}

#[cfg(unix)]
#[test]
fn a_clone_another_workweave_has_moved_aside_is_never_offered_to_be_removed() {
    let weave = weave();
    let (s1, aside) = seat_with_a_clone_moved_aside(&weave);
    succeed(&weave.root, &["workweave", "create", "s2"]);
    let s2 = weave.seat("s2");
    let folder = aside.parent().unwrap();
    let linked = s2.join(folder.strip_prefix(&s1).unwrap());
    std::fs::rename(&linked, weave.root.with_file_name("moved")).unwrap();
    std::os::unix::fs::symlink(folder, &linked).unwrap();

    let link = format!("a link stands at {}", linked.display());
    let named = |said: &str| {
        assert!(common::says(said, &link), "{said}");
        assert!(!said.contains("rm -rf"), "{said}");
        assert!(aside.is_dir(), "{said}");
    };

    let out = run(&weave.root, &["workweave", "delete", "s2"]);
    assert!(!out.status.success(), "{}", cli::describe(&out));
    named(&cli::describe(&out));

    for beside in ["lib", "extra"] {
        std::fs::rename(folder.join(beside), weave.root.with_file_name(beside)).unwrap();
    }
    let out = run(&weave.root, &["workweave", "delete", "s2"]);
    named(&refused_unrecognized(&out));
}

#[test]
fn land_refuses_the_discard_flag_outside_a_continue() {
    let weave = weave();
    let s1 = seat_root_holds_notes(&weave);
    let out = run(&s1, &["land", "--retire", "--discard-unrecognized"]);
    cli::refused(&out, RefusalKind::InapplicableFlag);
    assert!(s1.join("NOTES.md").exists());
}

#[test]
fn a_project_still_setting_discard_unrecognized_refuses_until_doctor_fix_removes_it() {
    let weave = weave();
    let s1 = seat_root_holds_notes(&weave);
    let manifest = project_dir(&weave.root).join("rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(
        &manifest,
        format!("{text}\n[workweave]\ndiscard-unrecognized = true\n"),
    )
    .unwrap();
    commit_all(&weave.root, "an earlier release's setting");

    let out = delete(&weave, &[]);
    let said = cli::describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(
        said.contains("unmigrated discard-unrecognized") && said.contains("rwv doctor --migrate"),
        "{said}"
    );
    assert!(s1.join("NOTES.md").exists(), "{said}");

    succeed(&weave.root, &["doctor", "--migrate"]);
    assert!(
        !std::fs::read_to_string(&manifest)
            .unwrap()
            .contains("discard-unrecognized"),
        "doctor --migrate removes the retired key"
    );
    let stderr = refused_unrecognized(&delete(&weave, &[]));
    assert!(stderr.contains("NOTES.md, scratch"), "{stderr}");
    assert!(!stderr.contains("set-discard-unrecognized"), "{stderr}");
}

#[test]
fn a_declared_disposable_path_goes_without_the_flag_and_the_rest_still_refuses() {
    let weave = weave();
    succeed(&weave.root, &["workweave", "set-disposable", "scratch"]);
    let s1 = seat_root_holds_notes(&weave);

    let stderr = refused_unrecognized(&delete(&weave, &[]));
    assert!(stderr.contains("NOTES.md"), "{stderr}");
    assert!(!stderr.contains("scratch,"), "{stderr}");
    std::fs::remove_file(s1.join("NOTES.md")).unwrap();

    let out = delete(&weave, &[]);
    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(!s1.exists());
}

/// An integration's outputs count only where it governs a member: with
/// cargo-workspace enabled by default but no Cargo member, a `target/` holding
/// a file is someone's content.
#[test]
fn a_target_directory_refuses_in_a_weave_with_no_cargo_member() {
    let weave = weave();
    let s1 = weave.seat("s1");
    std::fs::create_dir_all(s1.join("target")).unwrap();
    std::fs::write(s1.join("target").join("notes"), "mine\n").unwrap();

    let stderr = refused_unrecognized(&delete(&weave, &[]));

    assert!(
        stderr.contains("nothing declares disposable: target."),
        "{stderr}"
    );
    assert!(s1.join("target").join("notes").exists());
}

/// A directory tree holding no file holds nothing to lose.
#[test]
fn a_directory_tree_holding_no_file_goes_without_the_flag() {
    let weave = weave();
    let s1 = weave.seat("s1");
    std::fs::create_dir_all(s1.join("left").join("over")).unwrap();

    let out = delete(&weave, &[]);

    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(!s1.exists());
}

#[test]
fn a_linked_entry_goes_and_its_source_stays() {
    let weave = weave();
    let shared = weave.root.join("shared-cache");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("blob"), "x\n").unwrap();
    succeed(&weave.root, &["workweave", "set-link", "shared-cache"]);
    let s1 = weave.seat("s1");
    assert!(std::fs::symlink_metadata(s1.join("shared-cache")).is_ok());

    let out = delete(&weave, &[]);

    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(!s1.exists());
    assert!(
        shared.join("blob").exists(),
        "the link's target is untouched"
    );
}

#[test]
fn a_copied_entry_goes_while_identical_to_its_source_and_refuses_once_modified() {
    let weave = weave();
    std::fs::create_dir_all(weave.root.join("seed")).unwrap();
    std::fs::write(weave.root.join("seed").join("a"), "1\n").unwrap();
    std::fs::write(weave.root.join(".env"), "K=1\n").unwrap();
    succeed(&weave.root, &["workweave", "set-copy", "seed", ".env"]);
    let s1 = weave.seat("s1");
    assert_eq!(
        std::fs::read_to_string(s1.join("seed").join("a")).ok(),
        Some("1\n".to_owned())
    );

    std::fs::write(s1.join("seed").join("a"), "changed\n").unwrap();
    let stderr = refused_unrecognized(&delete(&weave, &[]));
    assert!(stderr.contains("seed"), "{stderr}");
    assert!(!stderr.contains(".env"), "{stderr}");

    std::fs::write(s1.join("seed").join("a"), "1\n").unwrap();
    let out = delete(&weave, &[]);
    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(!s1.exists());
}

#[test]
fn delete_of_a_root_holding_only_what_rwv_made_names_nothing() {
    let weave = weave();
    let s1 = weave.seat("s1");

    let out = delete(&weave, &[]);

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(!stderr.contains("nothing declares"), "{stderr}");
    assert!(!s1.exists());
}

/// A seat of a weave whose `lib` is a cargo package, so the seat's root
/// holds the links rwv surfaces for the cargo workspace beside the
/// `node_modules` npm's install hook leaves there.
fn cargo_seat(weave: &Weave) -> PathBuf {
    cargo_seat_with(weave, "")
}

/// [`cargo_seat`], the project's cargo-workspace integration set by
/// `integration`, the lines of its `[integrations.cargo-workspace]` table,
/// the seat made with no install hooks run where it is set.
fn cargo_seat_with(weave: &Weave, integration: &str) -> PathBuf {
    if !integration.is_empty() {
        let manifest = project_dir(&weave.root).join("rwv.toml");
        let mut text = std::fs::read_to_string(&manifest).unwrap();
        text.push_str(&format!("\n[integrations.cargo-workspace]\n{integration}"));
        std::fs::write(&manifest, text).unwrap();
    }
    let lib = common::under(&weave.root, LIB);
    std::fs::write(
        lib.join("Cargo.toml"),
        "[package]\nname = \"lib\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(lib.join("src")).unwrap();
    std::fs::write(lib.join("src/lib.rs"), "").unwrap();
    common::git_in(&lib, &["add", "-A"]);
    common::git_in(&lib, &["commit", "-qm", "cargo"]);
    succeed(&weave.root, &["lock"]);
    succeed(&weave.root, &["doctor", "--fix"]);
    let project = project_dir(&weave.root);
    common::git_in(&project, &["add", "-A"]);
    common::commit_staged(&project, "cargo");
    let s1 = match integration {
        "" => weave.seat("s1"),
        _ => {
            succeed(
                &weave.root,
                &[
                    "workweave",
                    "create",
                    "--project",
                    PROJECT,
                    "s1",
                    "--no-materialize",
                ],
            );
            weave
                .root
                .parent()
                .unwrap()
                .join(".workweaves")
                .join(format!("{PROJECT}--s1"))
        }
    };
    for link in ["Cargo.toml", "Cargo.lock"] {
        assert!(
            std::fs::read_link(s1.join(link)).is_ok(),
            "rwv surfaces {link} at the seat's root"
        );
    }
    std::fs::create_dir_all(s1.join("node_modules").join("left-pad")).unwrap();
    s1
}

#[test]
fn retire_names_none_of_the_links_rwv_surfaced_or_what_its_install_hooks_made() {
    let weave = weave();
    let s1 = cargo_seat(&weave);

    let out = run(&s1, &["land", "--retire"]);

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(!stderr.contains("nothing declares"), "{stderr}");
    assert!(!s1.exists());
}

#[test]
fn retire_beside_rwvs_surfaced_links_refuses_only_over_what_the_operator_left() {
    let weave = weave();
    let s1 = cargo_seat(&weave);
    std::fs::write(s1.join("NOTE-AT-ROOT.md"), "mine\n").unwrap();

    let stderr = refused_unrecognized(&run(&s1, &["land", "--retire"]));

    assert!(
        stderr.contains(
            "holds 1 entry at its root that nothing declares disposable: NOTE-AT-ROOT.md."
        ),
        "{stderr}"
    );
}

/// Classification is by declaration alone: a directory named like a build
/// directory is unrecognized unless an enabled integration declares it.
#[test]
fn a_build_looking_directory_nothing_declares_still_refuses() {
    let weave = weave();
    for integration in [
        "cargo-workspace",
        "npm-workspaces",
        "pnpm-workspaces",
        "uv-workspace",
    ] {
        succeed(
            &weave.root,
            &["integration", "set-enabled", integration, "false"],
        );
    }
    let s1 = weave.seat("s1");
    for name in ["target", "target2", "build", "node_modules"] {
        std::fs::create_dir_all(s1.join(name)).unwrap();
        std::fs::write(s1.join(name).join("x"), "x\n").unwrap();
    }

    let stderr = refused_unrecognized(&delete(&weave, &[]));

    assert!(
        stderr.contains("build, node_modules, target, target2."),
        "{stderr}"
    );
}

#[test]
fn a_cargo_target_directory_goes_where_the_cargo_integration_owns_it_and_target2_does_not() {
    let weave = weave();
    let s1 = cargo_seat(&weave);
    std::fs::create_dir_all(s1.join("target").join("debug")).unwrap();
    std::fs::write(s1.join("target").join("debug").join("out"), "x\n").unwrap();
    std::fs::create_dir_all(s1.join("target2")).unwrap();
    std::fs::write(s1.join("target2").join("out"), "x\n").unwrap();

    let stderr = refused_unrecognized(&run(&s1, &["land", "--retire"]));
    assert!(
        stderr.contains("nothing declares disposable: target2."),
        "{stderr}"
    );

    std::fs::remove_dir_all(s1.join("target2")).unwrap();
    let out = run(&s1, &["land", "--continue"]);
    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(!s1.exists());
}

/// The cargo-config surface, written for a compiler wrapper on `PATH`: rwv
/// makes the seat's `.cargo` directory to hold the link it surfaces there.
fn cargo_config_seat(weave: &Weave) -> PathBuf {
    let s1 = cargo_seat_with(
        weave,
        "patch-surface = \"cargo-config\"\nrustc-wrapper = \"true\"\n",
    );
    assert!(
        std::fs::read_link(s1.join(".cargo").join("config.toml")).is_ok(),
        "rwv surfaces .cargo/config.toml at the seat's root"
    );
    s1
}

#[test]
fn retire_names_no_directory_rwv_made_only_to_hold_links_it_surfaced() {
    let weave = weave();
    let s1 = cargo_config_seat(&weave);

    let out = run(&s1, &["land", "--retire"]);

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(!stderr.contains("nothing declares"), "{stderr}");
    assert!(!s1.exists());
}

#[test]
fn a_retire_whose_landing_relocks_names_none_of_the_cargo_files_rwv_surfaced() {
    let weave = weave();
    let s1 = cargo_config_seat(&weave);
    let lib = common::under(&s1, LIB);
    std::fs::write(lib.join("src/lib.rs"), "pub fn landed() {}\n").unwrap();
    common::git_in(&lib, &["commit", "-qam", "seat work"]);

    let out = run(&s1, &["land", "--retire"]);

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(!stderr.contains("nothing declares"), "{stderr}");
    assert!(!s1.exists());
}

#[test]
fn retire_refuses_a_directory_of_surfaced_links_holding_an_operator_file() {
    let weave = weave();
    let s1 = cargo_config_seat(&weave);
    std::fs::write(s1.join(".cargo").join("notes.txt"), "mine\n").unwrap();

    let stderr = refused_unrecognized(&run(&s1, &["land", "--retire"]));

    assert!(
        stderr.contains("nothing declares disposable: .cargo."),
        "{stderr}"
    );
}

/// A seat whose project checkout converts line endings holds the tracked
/// `Cargo.lock` with CRLF: carrying the accepted generation into it leaves
/// that checkout as it stands, so the seat reads clean and lands. A managed
/// file's line endings are its checkout's spelling, as git treats them, so a
/// change to them alone is not drift.
#[test]
fn a_seat_converting_line_endings_holds_the_carried_lock_clean_and_retires() {
    let weave = weave();
    common::LineEndings::Converted.pin(&project_dir(&weave.root));
    let s1 = cargo_config_seat(&weave);
    let project = s1.join("projects").join(PROJECT);
    let lock = std::fs::read(project.join("Cargo.lock")).unwrap();
    assert!(
        lock.windows(2).any(|pair| pair == b"\r\n"),
        "fixture check: the seat checks the lock out with CRLF"
    );
    assert_eq!(
        common::git_in(&project, &["status", "--porcelain"]),
        "",
        "the seat's project checkout is clean"
    );
    let doctor = run(&s1, &["doctor"]);
    let said = String::from_utf8_lossy(&doctor.stdout);
    assert!(
        !said.contains("Cargo.lock"),
        "the CRLF lock is the accepted generation: {said}"
    );

    let out = run(&s1, &["land", "--retire"]);

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(!s1.exists());
}

#[test]
fn the_removed_setter_refuses_naming_the_per_run_flag() {
    let weave = weave();
    let out = run(
        &weave.root,
        &["workweave", "set-discard-unrecognized", "true"],
    );
    let said = cli::describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(
        said.contains("`--discard-unrecognized` on `rwv workweave delete`"),
        "{said}"
    );
    assert!(
        !std::fs::read_to_string(project_dir(&weave.root).join("rwv.toml"))
            .unwrap()
            .contains("discard-unrecognized"),
        "{said}"
    );
}

/// A checkout the manifest does not name that links into a clone the weave
/// keeps, detached on a commit of its own.
fn seat_with_a_detached_linked_checkout(weave: &Weave) -> PathBuf {
    let s1 = weave.seat("s1");
    let linked = common::under(&s1, "local/owner/linked");
    common::git_in(
        common::under(&weave.root, LIB),
        &["worktree", "add", "--detach", &linked.to_string_lossy()],
    );
    std::fs::write(linked.join("only-here.txt"), "only here\n").unwrap();
    common::git_in(&linked, &["add", "only-here.txt"]);
    common::git_in(&linked, &["commit", "-m", "only here"]);
    s1
}

/// A clone placed in the workweave by hand, on a detached HEAD holding a
/// commit no branch reaches.
fn seat_with_a_detached_stray_clone(weave: &Weave) -> (PathBuf, PathBuf) {
    let s1 = weave.seat("s1");
    let stray = common::under(&s1, "local/owner/stray");
    common::git_in(
        &s1,
        &["clone", &weave.url("added"), &stray.to_string_lossy()],
    );
    common::git_in(&stray, &["checkout", "--detach"]);
    std::fs::write(stray.join("only-here.txt"), "only here\n").unwrap();
    common::git_in(&stray, &["add", "only-here.txt"]);
    common::git_in(&stray, &["commit", "-m", "only here"]);
    (s1, stray)
}

/// Every `rwv` command a refusal prints, as a line of its own or between
/// backticks, with the commands that only explain aside.
fn printed_rwv_commands(stderr: &str) -> Vec<Vec<String>> {
    let mut found = Vec::new();
    for line in stderr.lines() {
        let line = line.trim();
        let spans = line
            .split('`')
            .skip(1)
            .step_by(2)
            .chain(std::iter::once(line));
        for span in spans {
            let words: Vec<String> = span.split_whitespace().map(str::to_owned).collect();
            if words.first().map(String::as_str) != Some("rwv")
                || words.get(1).is_none_or(|word| word.ends_with(':'))
                || words[1] == "explain"
                || !words.iter().any(|word| word.starts_with("--"))
            {
                continue;
            }
            if !found.contains(&words) {
                found.push(words);
            }
        }
    }
    found
}

/// Each command the refusal prints with a flag in it parses: the parser
/// answers `--help` only to a line whose every flag it accepts.
fn assert_every_printed_flag_parses(weave: &Weave, stderr: &str) {
    let commands = printed_rwv_commands(stderr);
    for words in &commands {
        let mut args: Vec<&str> = words[1..].iter().map(String::as_str).collect();
        args.push("--help");
        let out = run(&weave.root, &args);
        assert!(
            out.status.success(),
            "`{}` is printed by a refusal and the parser rejects it:\n{}",
            words.join(" "),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn retire_names_only_flags_land_accepts_over_a_detached_linked_checkout() {
    let weave = weave();
    let s1 = seat_with_a_detached_linked_checkout(&weave);

    let out = run(&s1, &["land", "--retire"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "rwv land: local/owner/linked: alignment detached with unpushed commits {OUTSIDE}"
        )) || stderr.contains("local/owner/linked (not a manifest member): alignment detached"),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "`rwv land --continue --discard-unlanded` keeps these commits as a restore point"
        ),
        "{stderr}"
    );
    assert!(!stderr.contains("`--discard-unlanded` keeps"), "{stderr}");
    assert_every_printed_flag_parses(&weave, &stderr);
}

#[test]
fn land_continue_discard_unlanded_retires_a_detached_linked_checkout_keeping_its_commit() {
    let weave = weave();
    let s1 = seat_with_a_detached_linked_checkout(&weave);
    let linked = common::under(&s1, "local/owner/linked");
    let commit = common::git_in(&linked, &["rev-parse", "HEAD"]);
    run(&s1, &["land", "--retire"]);

    let out = run(&s1, &["land", "--continue", "--discard-unlanded"]);

    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(!s1.exists());
    let kept = common::git_in(
        common::under(&weave.root, LIB),
        &["for-each-ref", "--contains", &commit],
    );
    assert!(
        !kept.trim().is_empty(),
        "the commit is in a restore point, not lost"
    );
}

#[test]
fn retire_removes_a_clean_linked_checkout_the_manifest_does_not_name() {
    let weave = weave();
    let s1 = weave.seat("s1");
    let linked = common::under(&s1, "local/owner/linked");
    common::git_in(
        common::under(&weave.root, LIB),
        &["worktree", "add", "--detach", &linked.to_string_lossy()],
    );

    let out = run(&s1, &["land", "--retire"]);

    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(!s1.exists());
    assert!(
        !worktree_list(&common::under(&weave.root, LIB)).contains("local/owner/linked"),
        "the clone no longer registers the removed checkout"
    );
}

#[test]
fn land_refuses_discard_unlanded_outside_a_continue() {
    let weave = weave();
    let s1 = weave.seat("s1");
    let out = run(&s1, &["land", "--retire", "--discard-unlanded"]);
    cli::refused(&out, RefusalKind::InapplicableFlag);
    assert!(s1.exists());
}

/// A detached HEAD in a clone that is its own store holds commits no restore
/// point written there could keep: both verbs refuse, and no flag waives it.
#[test]
fn a_detached_stray_clone_holding_a_commit_refuses_retire_and_delete_alike() {
    let weave = weave();
    let (s1, stray) = seat_with_a_detached_stray_clone(&weave);

    let out = run(&s1, &["land", "--retire"]);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("\n\nrwv explain standalone-in-workweave\n")
            && stderr.contains(&format!(
                "local/owner/stray {OUTSIDE}: detached HEAD (1 commit(s))"
            )),
        "{stderr}"
    );
    assert!(stray.join("only-here.txt").is_file(), "{stderr}");
    assert_every_printed_flag_parses(&weave, &stderr);
    run(&s1, &["abort"]);

    let out = delete(&weave, &["--discard-uncommitted", "--discard-unlanded"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("\n\nrwv explain standalone-in-workweave\n"),
        "{stderr}"
    );
    assert!(stray.join("only-here.txt").is_file(), "{stderr}");
}

#[test]
fn every_flag_a_retire_refusal_prints_is_one_the_parser_accepts() {
    let weave = weave();
    let s1 = seat_root_holds_notes(&weave);
    let lib = common::under(&s1, LIB);
    std::fs::write(lib.join("landed.txt"), "landed\n").unwrap();
    common::git_in(&lib, &["add", "landed.txt"]);
    common::git_in(&lib, &["commit", "-qm", "seat work"]);
    let stderr = refused_unrecognized(&run(&s1, &["land", "--retire"]));
    assert!(
        printed_rwv_commands(&stderr).len() >= 2,
        "the refusal prints its ways out: {stderr}"
    );
    assert_every_printed_flag_parses(&weave, &stderr);
}

/// A test run left generated output in a member: the refusal lists the path
/// and says where generated output goes, and ignoring it in the member lets the
/// retire through.
#[test]
fn retire_over_untracked_generated_output_names_the_path_and_the_gitignore_way_out() {
    let weave = weave();
    let s1 = weave.seat("s1");
    let lib = common::under(&s1, LIB);
    std::fs::create_dir_all(lib.join("docs/__pycache__")).unwrap();
    std::fs::write(lib.join("docs/__pycache__/x.pyc"), "bytes\n").unwrap();

    let out = run(&s1, &["land", "--retire"]);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("local/owner/lib: edits dirty\n    docs/__pycache__/x.pyc\n"),
        "{stderr}"
    );
    assert!(
        stderr.contains("goes in that repo's `.gitignore`, and work to keep is committed"),
        "{stderr}"
    );
    assert_every_printed_flag_parses(&weave, &stderr);

    std::fs::write(lib.join(".gitignore"), "__pycache__/\n").unwrap();
    common::git_in(&lib, &["add", ".gitignore"]);
    common::git_in(&lib, &["commit", "-qm", "ignore generated output"]);
    let out = run(&s1, &["land", "--retire"]);
    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(!s1.exists());
}

/// What the landing's own preflight does not judge, the project repo's
/// untracked files, stops the retire after the landing, and that stop says
/// the same.
#[test]
fn a_retire_stopped_after_the_landing_over_an_untracked_file_says_where_it_goes() {
    let weave = weave();
    let s1 = weave.seat("s1");
    let lib = common::under(&s1, LIB);
    std::fs::write(lib.join("landed.txt"), "landed\n").unwrap();
    common::git_in(&lib, &["add", "landed.txt"]);
    common::git_in(&lib, &["commit", "-qm", "seat work"]);
    std::fs::write(project_dir(&s1).join("generated.out"), "bytes\n").unwrap();

    let out = run(&s1, &["land", "--retire"]);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(!out.status.success(), "{stderr}");
    assert!(
        common::under(&weave.root, LIB).join("landed.txt").exists(),
        "the landing completed: {stderr}"
    );
    assert!(
        stderr.contains("projects/app: edits dirty\n    generated.out\n"),
        "{stderr}"
    );
    assert!(
        stderr.contains("the landing is done and the workweave was not deleted; generated output a repo should never hold goes in that repo's `.gitignore`, and work to keep is committed, then `rwv land --continue` re-runs the retire check"),
        "{stderr}"
    );
    assert!(!stderr.contains("once these are clean"), "{stderr}");
    assert_every_printed_flag_parses(&weave, &stderr);
}

/// Stops the retire once it has removed the checkout the manifest does not
/// name. Each run is held at the first removal it makes and killed there, and
/// the next finishes that removal, so the third one's is the unlisted
/// checkout's.
#[cfg(not(feature = "jj-engine"))]
#[cfg(feature = "test-pause")]
fn stop_the_retire_past_the_unlisted_removal(
    weave: &Weave,
    s1: &Path,
    first: &[&str],
    resume: &[&str],
) {
    for (n, args) in [first, resume, resume].into_iter().enumerate() {
        let mut cmd = common::rwv_std();
        cmd.args(args).current_dir(s1);
        let pause = weave.root.parent().unwrap().join(format!("pause{n}"));
        common::pause::Paused::spawn(cmd, "remove-deleted", &pause)
            .unwrap_or_else(|e| panic!("{e}"))
            .kill();
    }
}

#[cfg(feature = "test-pause")]
#[cfg(not(feature = "jj-engine"))]
#[test]
fn abort_names_an_unlisted_checkout_it_does_not_make_again_and_its_restore_point() {
    let weave = weave();
    let s1 = seat_with_a_detached_linked_checkout(&weave);
    let linked = common::under(&s1, "local/owner/linked");
    let commit = common::git_in(&linked, &["rev-parse", "HEAD"]);
    run(&s1, &["land", "--retire"]);
    stop_the_retire_past_the_unlisted_removal(
        &weave,
        &s1,
        &["land", "--continue", "--discard-unlanded"],
        &["land", "--continue", "--discard-unlanded"],
    );
    assert!(!linked.exists(), "the retire removed the unlisted checkout");
    assert!(
        project_dir(&s1).is_dir(),
        "the retire stopped before the project checkout"
    );

    let out = run(&s1, &["abort"]);
    let said = cli::describe(&out);

    assert!(out.status.success(), "{said}");
    assert!(!said.contains("everything"), "{said}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let named = stderr
        .lines()
        .find(|line| line.contains("did not make again the checkout"))
        .unwrap_or_else(|| panic!("{said}"));
    assert!(named.contains("linked"), "{said}");
    let shows = stderr
        .lines()
        .find_map(|line| line.split_once("this shows it: ").map(|(_, cmd)| cmd))
        .unwrap_or_else(|| panic!("{said}"));
    let name = shows.rsplit(' ').next().unwrap();
    let kept = common::git_in(
        common::under(&weave.root, LIB),
        &["rev-list", &format!("refs/rwv/backup/{name}")],
    );
    assert!(kept.lines().any(|held| held == commit), "{said}");
    let mut command = crate::common::cleared_env::command("sh");
    command
        .args(["-c", shows])
        .current_dir(&weave.root)
        .envs(common::git_config_env(&[]))
        .env("PATH", common::path_finding_this_rwv());
    let ran = command.output().unwrap();
    assert!(ran.status.success(), "{shows}: {}", cli::describe(&ran));
}

#[cfg(feature = "test-pause")]
#[cfg(not(feature = "jj-engine"))]
#[test]
fn abort_names_an_unlisted_checkout_holding_nothing_to_keep_without_a_restore_point() {
    let weave = weave();
    let s1 = weave.seat("s1");
    let linked = common::under(&s1, "local/owner/linked");
    common::git_in(
        common::under(&weave.root, LIB),
        &["worktree", "add", "--detach", &linked.to_string_lossy()],
    );
    stop_the_retire_past_the_unlisted_removal(
        &weave,
        &s1,
        &["land", "--retire"],
        &["land", "--continue"],
    );
    assert!(!linked.exists(), "the retire removed the unlisted checkout");

    let out = run(&s1, &["abort"]);
    let said = cli::describe(&out);

    assert!(out.status.success(), "{said}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.lines().any(
            |line| line.contains("did not make again the checkout") && line.contains("linked")
        ),
        "{said}"
    );
    assert!(!stderr.contains("restore point"), "{said}");
}
