//! Which checkouts replay adds and removes. Both are decided against the
//! manifest the project-repo replay produces: a member it names is never
//! pruned, a member it does not name is never materialized, and nothing is
//! pruned until every repo has replayed. Role plays no part.

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;

use repoweave::diagnosis::State;

const PROJECT: &str = "app";
const LIB: &str = "local/owner/lib";
const EXTRA: &str = "local/owner/extra";

struct Weave {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    extra_url: String,
}

fn project_dir(workspace: &Path) -> PathBuf {
    workspace.join("projects").join(PROJECT)
}

fn upstream_repo(upstream: &Path, name: &str) -> PathBuf {
    let repo = upstream.join("owner").join(name);
    std::fs::create_dir_all(&repo).unwrap();
    common::git_in(&repo, &["init", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "init\n").unwrap();
    common::git_in(&repo, &["add", "."]);
    common::git_in(&repo, &["commit", "-m", "initial"]);
    repo
}

/// A primary weave whose project names one owned member. A second upstream
/// repo, `extra`, is there for a seat to add.
fn weave() -> Weave {
    let tmp = common::tempdir().unwrap();
    let root = tmp.path().join("ws");
    std::fs::create_dir_all(root.join("projects")).unwrap();
    let upstream = tmp.path().join("upstream");
    let lib = upstream_repo(&upstream, "lib");
    let extra = upstream_repo(&upstream, "extra");
    let lib_clone = common::under(&root, LIB);
    common::git_in(
        tmp.path(),
        &[
            "clone",
            &common::file_url(&lib),
            &lib_clone.to_string_lossy(),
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
            "[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \"{}\"\nbranch = \"main\"\nrole = \"owned\"\n",
            common::file_url(&lib)
        ),
    )
    .unwrap();
    std::fs::write(root.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    common::pin_every_member(&root);
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["commit", "-m", "initial"]);

    Weave {
        _tmp: tmp,
        root,
        extra_url: common::file_url(&extra),
    }
}

fn run(dir: &Path, args: &[&str]) -> Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

fn succeed(dir: &Path, args: &[&str]) -> String {
    let out = run(dir, args);
    assert!(
        out.status.success(),
        "rwv {args:?} in {} failed:\nstdout:\n{}\nstderr:\n{}",
        dir.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// `rwv workweave create` run from `from`, which forks the seat from it.
fn seat(weave: &Weave, from: &Path, name: &str) -> PathBuf {
    succeed(from, &["workweave", "create", "--project", PROJECT, name]);
    weave
        .root
        .parent()
        .unwrap()
        .join(".workweaves")
        .join(format!("{PROJECT}--{name}"))
}

/// `rwv member add`, `rwv lock`, then commit both files in the project repo.
fn add_and_commit(workspace: &Path, url: &str, role: &str) {
    succeed(workspace, &["member", "add", url, "--role", role]);
    succeed(workspace, &["lock"]);
    let project = project_dir(workspace);
    common::git_in(&project, &["add", "rwv.toml", "rwv.lock"]);
    common::commit_staged(&project, "add extra");
}

fn names_extra(workspace: &Path) -> bool {
    let project = project_dir(workspace);
    ["rwv.toml", "rwv.lock"].iter().all(|file| {
        std::fs::read_to_string(project.join(file))
            .unwrap()
            .contains(EXTRA)
    })
}

fn assert_no_prune_line(stdout: &str) {
    assert!(
        !stdout.contains(&format!("{EXTRA}: pruned")),
        "replay pruned a member this side added:\n{stdout}"
    );
}

fn assert_not_pruned(stdout: &str, workspace: &Path) {
    assert_no_prune_line(stdout);
    assert!(
        common::under(workspace, EXTRA).is_dir(),
        "{EXTRA} must still be checked out in {}",
        workspace.display()
    );
}

#[test]
fn a_seat_that_adds_a_reference_member_lands_and_retires_with_it() {
    let weave = weave();
    let s1 = seat(&weave, &weave.root, "s1");
    add_and_commit(&s1, &weave.extra_url, "reference");

    let out = run(&s1, &["land", "--retire"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_no_prune_line(&stdout);
    assert!(
        stdout.contains(&format!(
            "{EXTRA}: kept (not in the target's lock; the replayed manifest names it)"
        )),
        "the replay must say it kept the member and why:\n{stdout}"
    );
    assert!(
        out.status.success(),
        "land --retire must land and retire:\nstdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!s1.exists(), "--retire must delete the seat");
    assert!(names_extra(&weave.root), "the target must name the member");
    assert!(
        common::under(&weave.root, EXTRA).is_dir(),
        "the target must keep its checkout of the member"
    );
}

/// The parent seat adds a member; a child forked before the add lands into
/// it, and then the parent lands into primary. Neither landing may take the
/// parent's checkout.
#[test]
fn a_parent_seat_keeps_a_member_it_added_through_its_childs_landing_and_its_own() {
    let weave = weave();
    let home = seat(&weave, &weave.root, "home");
    let child = seat(&weave, &home, "child");
    add_and_commit(&home, &weave.extra_url, "owned");

    let lib = common::under(&child, LIB);
    std::fs::write(lib.join("work.txt"), "work\n").unwrap();
    common::git_in(&lib, &["add", "work.txt"]);
    common::git_in(&lib, &["commit", "-m", "work"]);
    succeed(&child, &["lock", "--commit"]);

    let child_landing = succeed(&child, &["land", "--history", "linear", "--retire"]);
    assert_not_pruned(&child_landing, &home);

    let home_landing = succeed(&home, &["land", "--history", "linear"]);
    assert_not_pruned(&home_landing, &home);
    assert!(
        names_extra(&home),
        "the parent seat must still name the member"
    );
    assert!(names_extra(&weave.root), "primary must name the member");
}

#[test]
fn a_pull_from_a_seat_forked_before_the_add_keeps_the_added_member() {
    let weave = weave();
    let home = seat(&weave, &weave.root, "home");
    let child = seat(&weave, &home, "child");
    add_and_commit(&home, &weave.extra_url, "owned");
    commit_note(&project_dir(&child), "child: note");

    let stdout = succeed(&child, &["land", "--history", "linear"]);
    assert_not_pruned(&stdout, &home);
    assert!(
        names_extra(&home),
        "the seat landed into must still name the member"
    );
}

#[test]
fn a_member_the_source_dropped_is_pruned() {
    let weave = weave();
    add_and_commit(&weave.root, &weave.extra_url, "owned");
    let s1 = seat(&weave, &weave.root, "s1");
    assert!(
        common::under(&s1, EXTRA).is_dir(),
        "the seat starts with the member"
    );

    succeed(&weave.root, &["member", "remove", EXTRA]);
    succeed(&weave.root, &["lock"]);

    let stdout = succeed(&s1, &["land"]);
    assert!(
        stdout.contains(&format!("{EXTRA}: pruned (dropped from lock)")),
        "a member the source dropped must be pruned:\n{stdout}"
    );
    assert!(
        !common::under(&s1, EXTRA).exists(),
        "the seat's checkout of the dropped member must be gone"
    );
}

/// Replaying CWD's whole history onto a source it shares no commit with keeps
/// CWD's member in the replayed manifest, so the checkout stays.
#[test]
fn a_seat_with_no_history_in_common_with_its_target_keeps_its_members() {
    let weave = weave();
    let s1 = seat(&weave, &weave.root, "s1");
    let project = project_dir(&s1);
    let root = common::git_in(
        &project,
        &["commit-tree", "HEAD^{tree}", "-m", "unrelated root"],
    );
    common::git_in(&project, &["reset", "--soft", &root]);
    add_and_commit(&s1, &weave.extra_url, "owned");

    let stdout = succeed(&s1, &["land", "--history", "linear"]);
    assert_not_pruned(&stdout, &s1);
    assert!(
        stdout.contains(&format!(
            "{EXTRA}: kept (not in the target's lock; the replayed manifest names it)"
        )),
        "the replay must say it kept the member and why:\n{stdout}"
    );
    assert!(names_extra(&weave.root), "the target must name the member");
}

/// `rwv member remove` (checkout kept), `rwv lock`, then commit both files.
fn drop_and_commit(workspace: &Path, _message: &str) {
    succeed(workspace, &["member", "remove", EXTRA]);
    succeed(workspace, &["lock"]);
}

fn commit_note(repo: &Path, text: &str) {
    std::fs::write(repo.join("notes.txt"), text).unwrap();
    common::git_in(repo, &["add", "notes.txt"]);
    common::git_in(repo, &["commit", "-m", "note"]);
}

fn head(repo: &Path) -> String {
    common::git_in(repo, &["rev-parse", "HEAD"])
}

/// The target drops the member; the seat drops it and adds it back. The
/// replayed manifest names it, so the seat keeps its own checkout and the
/// landed lock pins the seat's commit — never the primary clone's, which has
/// moved on since.
#[test]
fn a_member_dropped_and_re_added_here_keeps_its_checkout_through_a_landing() {
    let weave = weave();
    add_and_commit(&weave.root, &weave.extra_url, "owned");
    let target = seat(&weave, &weave.root, "target");
    let s1 = seat(&weave, &target, "s1");
    let own = head(&common::under(&s1, EXTRA));

    commit_note(&project_dir(&s1), "the seat's own history\n");
    drop_and_commit(&s1, "seat drops extra");
    succeed(&s1, &["member", "add", &weave.extra_url, "--role", "owned"]);

    drop_and_commit(&target, "target drops extra");

    let canonical = common::under(&weave.root, EXTRA);
    std::fs::write(canonical.join("later.txt"), "later\n").unwrap();
    common::git_in(&canonical, &["add", "later.txt"]);
    common::git_in(&canonical, &["commit", "-m", "primary moves on"]);
    let primary_tip = head(&canonical);

    let stdout = succeed(&s1, &["land", "--history", "linear"]);
    assert_not_pruned(&stdout, &s1);
    assert_eq!(head(&common::under(&s1, EXTRA)), own);
    for workspace in [&s1, &target] {
        assert!(
            names_extra(workspace),
            "{} must name the member:\n{stdout}",
            workspace.display()
        );
        let lock = std::fs::read_to_string(project_dir(workspace).join("rwv.lock")).unwrap();
        assert!(
            lock.contains(&own) && !lock.contains(&primary_tip),
            "the lock in {} must pin the seat's own commit {own}, not the primary \
             clone's {primary_tip}:\n{lock}",
            workspace.display()
        );
    }
}

/// The source drops the member, and the repo `conflicted` picks out holds a
/// commit on each side that conflicts, so the replay parks on that repo.
fn parked_pull_of_a_drop(weave: &Weave, conflicted: fn(&Path) -> PathBuf) -> PathBuf {
    add_and_commit(&weave.root, &weave.extra_url, "owned");
    let s1 = seat(weave, &weave.root, "s1");
    commit_note(&conflicted(&s1), "seat\n");
    commit_note(&conflicted(&weave.root), "primary\n");
    succeed(&weave.root, &["lock", "--commit"]);
    drop_and_commit(&weave.root, "drop extra");

    let out = run(&s1, &["land", "--history", "linear"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !out.status.success(),
        "the conflicting note must park the replay:\nstdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_not_pruned(&stdout, &s1);
    s1
}

fn lib_dir(workspace: &Path) -> PathBuf {
    common::under(workspace, LIB)
}

#[test]
fn a_replay_parked_on_the_project_repo_prunes_nothing_and_abort_keeps_the_checkout() {
    let weave = weave();
    let s1 = parked_pull_of_a_drop(&weave, project_dir);

    succeed(&s1, &["abort"]);
    assert!(
        common::under(&s1, EXTRA).is_dir(),
        "abort must leave the checkout the parked op found"
    );
    assert!(
        names_extra(&s1),
        "abort must leave the seat naming the member"
    );
}

#[test]
fn a_replay_parked_on_a_member_repo_prunes_nothing_and_abort_keeps_the_checkout() {
    let weave = weave();
    let s1 = parked_pull_of_a_drop(&weave, lib_dir);

    succeed(&s1, &["abort"]);
    assert!(
        common::under(&s1, EXTRA).is_dir(),
        "abort must leave the checkout the parked op found"
    );
    assert!(
        names_extra(&s1),
        "abort must leave the seat naming the member"
    );
}

#[test]
fn a_prune_deferred_by_a_parked_replay_runs_on_continue() {
    let weave = weave();
    let s1 = parked_pull_of_a_drop(&weave, project_dir);

    let project = project_dir(&s1);
    std::fs::write(project.join("notes.txt"), "resolved\n").unwrap();
    common::git_in(&project, &["add", "notes.txt"]);
    let stdout = succeed(&s1, &["land", "--continue"]);
    assert!(
        stdout.contains(&format!("{EXTRA}: pruned (dropped from lock)")),
        "the resumed replay must prune the member the source dropped:\n{stdout}"
    );
    assert!(!common::under(&s1, EXTRA).exists());
}

/// The seat's own history drops the member (a pull that pruned it); a later
/// pull from a source still naming it must not bring the checkout back.
#[test]
fn a_member_this_side_dropped_is_not_materialized_from_a_source_that_names_it() {
    let weave = weave();
    add_and_commit(&weave.root, &weave.extra_url, "owned");
    let s1 = seat(&weave, &weave.root, "s1");
    let s2 = seat(&weave, &weave.root, "s2");
    drop_and_commit(&s2, "drop extra");

    let stdout = succeed(&s1, &["land", "--target", "app--s2", "--history", "linear"]);
    assert!(
        stdout.contains(&format!("{EXTRA}: pruned (dropped from lock)")),
        "{stdout}"
    );

    let out = run(&s1, &["land"]);
    let stderr = common::cli::refused(&out, State::TargetMemberChanges);
    assert!(stderr.contains("removed"), "{stderr}");
    assert!(!common::under(&s1, EXTRA).exists());
    assert!(!names_extra(&s1));
}

/// The `members` array of a `--json` envelope, after asserting the op
/// succeeded.
fn members_of(dir: &Path, args: &[&str]) -> Vec<serde_json::Value> {
    let stdout = succeed(dir, args);
    let envelope: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("rwv {args:?} printed no envelope ({e}):\n{stdout}"));
    envelope["members"]
        .as_array()
        .unwrap_or_else(|| panic!("the envelope must carry `members`:\n{stdout}"))
        .clone()
}

fn assert_one_member(members: &[serde_json::Value], kind: &str, workspace: &Path) {
    assert_eq!(members.len(), 1, "{members:#?}");
    assert_eq!(members[0]["kind"], kind, "{members:#?}");
    assert_eq!(members[0]["path"], EXTRA, "{members:#?}");
    assert!(
        members[0]["absolute_path"]
            .as_str()
            .is_some_and(|p| Path::new(p) == common::under(workspace, EXTRA)),
        "{members:#?}"
    );
}

#[test]
fn json_records_a_member_kept_because_this_side_added_it() {
    let weave = weave();
    let s1 = seat(&weave, &weave.root, "s1");
    add_and_commit(&s1, &weave.extra_url, "owned");

    let members = members_of(&s1, &["land", "--json"]);
    assert_one_member(&members, "kept", &s1);
}

#[test]
fn json_records_a_member_kept_across_histories_with_no_commit_in_common() {
    let weave = weave();
    let s1 = seat(&weave, &weave.root, "s1");
    let project = project_dir(&s1);
    let root = common::git_in(
        &project,
        &["commit-tree", "HEAD^{tree}", "-m", "unrelated root"],
    );
    common::git_in(&project, &["reset", "--soft", &root]);
    add_and_commit(&s1, &weave.extra_url, "owned");

    let members = members_of(&s1, &["land", "--history", "linear", "--json"]);
    assert_one_member(&members, "kept", &s1);
}

/// A seat holding the member, after the primary dropped it.
fn seat_behind_a_drop(weave: &Weave) -> PathBuf {
    add_and_commit(&weave.root, &weave.extra_url, "owned");
    let s1 = seat(weave, &weave.root, "s1");
    drop_and_commit(&weave.root, "drop extra");
    s1
}

#[test]
fn json_records_a_pruned_member() {
    let weave = weave();
    let s1 = seat_behind_a_drop(&weave);

    let members = members_of(&s1, &["land", "--json"]);
    assert_one_member(&members, "pruned", &s1);
    assert!(!common::under(&s1, EXTRA).exists());
}

const SEAT_BRANCH: &str = "app--s1";

fn branch_exists(store: &Path, branch: &str) -> bool {
    !common::git_in(store, &["branch", "--list", branch]).is_empty()
}

fn registered_worktrees(store: &Path) -> usize {
    common::git_in(store, &["worktree", "list", "--porcelain"])
        .lines()
        .filter(|line| line.starts_with("worktree "))
        .count()
}

/// After the seat's prune the primary's clone holds nothing of the seat's —
/// no worktree registration, no branch — so `rwv member remove --delete`
/// in the primary deletes it.
fn assert_the_clone_is_released(weave: &Weave) {
    let clone = common::under(&weave.root, EXTRA);
    assert_eq!(
        registered_worktrees(&clone),
        1,
        "only the clone's own checkout may stay registered:\n{}",
        common::git_in(&clone, &["worktree", "list", "--porcelain"])
    );
    assert!(
        !branch_exists(&clone, SEAT_BRANCH),
        "the prune must retire the branch the seat was given in the clone"
    );
    succeed(&weave.root, &["member", "remove", EXTRA, "--delete"]);
    assert!(!clone.exists());
}

#[test]
fn pruning_a_member_the_source_dropped_releases_the_primarys_clone() {
    let weave = weave();
    let s1 = seat_behind_a_drop(&weave);
    assert!(
        branch_exists(&common::under(&weave.root, EXTRA), SEAT_BRANCH),
        "fixture: the seat holds a branch in the clone"
    );

    let stdout = succeed(&s1, &["land"]);
    assert!(
        stdout.contains(&format!("{EXTRA}: pruned (dropped from lock)")),
        "{stdout}"
    );
    assert_the_clone_is_released(&weave);
}

/// The seat's branch holds a commit no baseline contains while its checkout of
/// a member the target dropped sits detached on the clone's tip. `rwv sync`
/// judges every member's alignment before anything moves, so it refuses the
/// detached checkout and prunes nothing: the checkout and the branch with its
/// commit stay where they were. Keeping such a branch when its checkout is
/// released is `member remove --delete`'s to show.
#[test]
fn a_detached_checkout_of_a_dropped_member_refuses_the_sync_and_keeps_its_branch() {
    let weave = weave();
    let s1 = seat_behind_a_drop(&weave);
    let checkout = common::under(&s1, EXTRA);
    commit_note(&checkout, "only on the seat's branch\n");
    let kept = head(&checkout);
    common::git_in(&checkout, &["checkout", "-q", "--detach", "HEAD~1"]);
    let project_before = head(&s1.join("projects/app"));

    let out = run(&s1, &["sync"]);
    let stderr = common::cli::refused(
        &out,
        repoweave::diagnosis::State::AlignmentDetachedElsewhere,
    );

    assert!(stderr.contains(EXTRA), "{stderr}");
    assert!(checkout.exists(), "{stderr}");
    assert_eq!(head(&s1.join("projects/app")), project_before);
    let clone = common::under(&weave.root, EXTRA);
    assert_eq!(common::git_in(&clone, &["rev-parse", SEAT_BRANCH]), kept);
}

/// A seat behind a drop whose checkout of the dropped member holds untracked
/// work, so replay's prune of it is refused.
fn seat_with_an_unprunable_drop(weave: &Weave) -> PathBuf {
    let s1 = seat_behind_a_drop(weave);
    std::fs::write(common::under(&s1, EXTRA).join("scratch.txt"), "untracked\n").unwrap();
    s1
}

const COMPLETED: &str =
    "completed: replay and relock finished and the op record is cleared, so `rwv abort` does not apply";

/// The op ran to completion and only the prune was refused: exit 1, a message
/// that says abort does not apply and names the checkout, the checkout and
/// its work still on disk, and no op-state left for abort to find.
fn assert_completed_with_the_checkout_left(out: &Output, verb: &str, s1: &Path) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    for expected in [
        format!("{verb} {COMPLETED}"),
        format!(":\n  {EXTRA}\n"),
        format!("Re-running {verb} will not prune it."),
        format!("\n  rwv member remove {EXTRA} --delete"),
    ] {
        assert!(
            stderr.contains(&expected),
            "expected {expected:?}:\n{stderr}"
        );
    }
    assert!(common::under(s1, EXTRA).join("scratch.txt").is_file());
    assert!(!s1.join(".rwv-op").exists(), "{stderr}");
    let abort = run(s1, &["abort"]);
    assert!(
        String::from_utf8_lossy(&abort.stderr).contains("no operation in progress"),
        "abort must agree that it does not apply"
    );
}

#[test]
fn a_refused_prune_fails_land_once_it_completes() {
    let weave = weave();
    let s1 = seat_with_an_unprunable_drop(&weave);

    let out = run(&s1, &["land"]);
    assert_completed_with_the_checkout_left(&out, "land", &s1);
    assert!(!weave.root.join(".rwv-op-lease").exists());
    assert!(!names_extra(&s1) && !names_extra(&weave.root));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&format!(
            "{EXTRA}: prune skipped: {EXTRA}: edits dirty\n    scratch.txt\n{EXTRA}: dropped \
             from lock; once nothing above refuses it, remove the checkout with `rwv member \
             remove {EXTRA} --delete`\n"
        )) && !stderr.contains("re-run sync"),
        "a re-run cannot prune what the relock no longer names, so the remedy must not \
         offer one:\n{stderr}"
    );
}

/// A sync that takes in a drop it cannot prune says which checkout it kept
/// and why, under either history, before it fails on it.
#[test]
fn a_sync_that_cannot_prune_a_dropped_checkout_says_so_and_why() {
    for history in ["linear", "merge"] {
        let weave = weave();
        let s1 = seat_with_an_unprunable_drop(&weave);
        commit_note(&project_dir(&s1), "the seat's own project commit\n");

        let out = run(&s1, &["sync", "--history", history]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{history}:\n{stderr}");
        assert!(
            stderr.contains(&format!(
                "rwv sync: {EXTRA}: prune skipped: {EXTRA}: edits dirty\n    scratch.txt\n"
            )),
            "{history}:\n{stderr}"
        );
        assert!(common::under(&s1, EXTRA).join("scratch.txt").is_file());
    }
}

/// Replay refuses the prune, then the op `args` starts reaches a relock commit
/// the project repo's hook refuses: the seat declares the member on a branch
/// it holds no work of its own on, so the landing moves the member there and
/// relocks. Returns the seat, the hook, and the run.
fn park_in_relock_after_a_refused_prune(
    weave: &Weave,
    args: &[&str],
) -> (PathBuf, PathBuf, Output) {
    let s1 = seat_behind_a_drop(weave);
    let lib = lib_dir(&weave.root);
    common::git_in(&lib, &["branch", "dev"]);
    common::git_in(&lib, &["switch", "-q", "dev"]);
    std::fs::write(lib.join("dev.txt"), "work\n").unwrap();
    common::git_in(&lib, &["add", "dev.txt"]);
    common::git_in(&lib, &["commit", "-m", "dev.txt"]);
    common::git_in(&lib, &["switch", "-q", "main"]);
    succeed(&s1, &["member", "set-branch", LIB, "dev"]);
    std::fs::write(common::under(&s1, EXTRA).join("scratch.txt"), "untracked\n").unwrap();
    let hooks = weave.root.parent().unwrap().join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("commit-msg");
    common::write_executable(&hook, "#!/bin/sh\nexit 1\n");

    common::git_in(
        project_dir(&weave.root),
        &["config", "core.hooksPath", &hooks.to_string_lossy()],
    );

    let parked = run(&s1, args);
    (s1, hook, parked)
}

fn assert_parked_after_the_refused_prune(parked: &Output, s1: &Path) {
    let stderr = String::from_utf8_lossy(&parked.stderr);
    assert!(
        s1.join(".rwv-op").exists(),
        "the refused relock commit must park the op:\n{stderr}"
    );
    assert!(
        stderr.contains(&format!("{EXTRA}: prune skipped")),
        "replay must have refused the prune before the park:\n{stderr}"
    );
}

/// The resume re-enters at relock, past replay, and still finds the checkout
/// replay left.
#[test]
fn a_resume_past_replay_still_fails_on_the_checkout_replay_left() {
    let weave = weave();
    let (s1, hook, parked) = park_in_relock_after_a_refused_prune(
        &weave,
        &["land", "--history", "linear", "--allow-member-change", LIB],
    );
    assert!(!parked.status.success(), "the hook must have refused");
    assert_parked_after_the_refused_prune(&parked, &s1);

    std::fs::remove_file(&hook).unwrap();
    let out = run(&s1, &["land", "--continue"]);
    assert!(
        !String::from_utf8_lossy(&out.stderr).contains("prune skipped"),
        "the resume must not have re-run replay"
    );
    assert_completed_with_the_checkout_left(&out, "land", &s1);
}

/// A resumed `land` that re-entered past replay has no outcomes to report,
/// and still prints its envelope once complete.
#[test]
fn json_a_complete_land_resumed_past_replay_prints_its_envelope() {
    let weave = weave();
    let (s1, hook, parked) = park_in_relock_after_a_refused_prune(
        &weave,
        &["land", "--history", "linear", "--allow-member-change", LIB],
    );
    assert!(!parked.status.success(), "the hook must have refused");
    assert_parked_after_the_refused_prune(&parked, &s1);

    std::fs::remove_file(&hook).unwrap();
    let out = run(&s1, &["land", "--continue", "--json"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains(&format!("land {COMPLETED}")), "{stderr}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let envelope: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("a complete op prints its envelope ({e}):\n{stdout}"));
    assert_eq!(envelope["complete"], true, "{envelope:#}");
    assert_eq!(envelope["resumed"], "relock", "{envelope:#}");
    assert_eq!(envelope["outcomes"], serde_json::json!([]), "{envelope:#}");
}

/// The route line a refusal ends with, and the only one in `stderr`.
/// Retire refused over the edits in the checkout replay could not prune: they
/// are judged before anything moves, so the workweave, the checkout, the work
/// in it are intact, and no op was started.
fn assert_retire_refused_with_the_work_intact(out: &Output, weave: &Weave, s1: &Path) {
    let stderr = common::cli::refused(out, State::EditsDirty);
    assert_eq!(
        std::fs::read_to_string(common::under(s1, EXTRA).join("scratch.txt")).ok(),
        Some("untracked\n".to_owned()),
        "the uncommitted work must survive the refused retire:\n{stderr}"
    );
    assert!(s1.join("projects").join(PROJECT).join("rwv.toml").is_file());
    assert!(!s1.join(".rwv-op").exists());
    assert!(!weave.root.join(".rwv-op-lease").exists());
}

#[test]
fn a_retire_refuses_over_the_edits_in_a_checkout_replay_could_not_prune() {
    let weave = weave();
    let s1 = seat_with_an_unprunable_drop(&weave);

    let out = run(&s1, &["land", "--retire"]);
    assert_retire_refused_with_the_work_intact(&out, &weave, &s1);
}

#[test]
fn a_refused_retire_lands_and_retires_once_the_edits_are_gone() {
    let weave = weave();
    let s1 = seat_with_an_unprunable_drop(&weave);
    let refused = run(&s1, &["land", "--retire"]);
    assert_retire_refused_with_the_work_intact(&refused, &weave, &s1);

    let checkout = common::under(&s1, EXTRA);
    std::fs::rename(
        checkout.join("scratch.txt"),
        weave.root.parent().unwrap().join("saved.txt"),
    )
    .unwrap();
    common::git_in(
        common::under(&weave.root, EXTRA),
        &["worktree", "remove", &checkout.to_string_lossy()],
    );

    let out = run(&s1, &["land", "--retire"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("retired workweave s1"), "{stderr}");
    assert!(!s1.exists(), "the resolved retire must delete the seat");
    assert!(!weave.root.join(".rwv-op-lease").exists());
}

#[test]
fn json_records_a_refused_prune_with_its_judged_state() {
    let weave = weave();
    let s1 = seat_with_an_unprunable_drop(&weave);

    let out = run(&s1, &["land", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let envelope: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("a completed op prints its envelope ({e}):\n{stdout}"));
    assert_eq!(envelope["complete"], true, "{envelope:#}");
    let members = envelope["members"].as_array().unwrap().clone();
    assert_one_member(&members, "prune-refused", &s1);
    assert_eq!(
        members[0]["refusal"],
        serde_json::Value::Null,
        "{members:#?}"
    );
    assert_eq!(members[0]["refused"][0]["axis"], "edits", "{members:#?}");
    assert_eq!(members[0]["refused"][0]["state"], "dirty", "{members:#?}");
    assert_eq!(
        members[0]["refused"][0]["listed"][0], "scratch.txt",
        "{members:#?}"
    );
    assert!(
        members[0]["message"]
            .as_str()
            .is_some_and(|m| m.contains("edits dirty")
                && m.contains(&format!("rwv member remove {EXTRA} --delete"))),
        "{members:#?}"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(&format!("land {COMPLETED}")),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(common::under(&s1, EXTRA).is_dir());
    assert!(!s1.join(".rwv-op").exists());
}

#[test]
fn json_a_land_whose_prune_was_refused_is_complete_and_exits_1() {
    let weave = weave();
    let s1 = seat_with_an_unprunable_drop(&weave);

    let out = run(&s1, &["land", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let envelope: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(envelope["complete"], true, "{envelope:#}");
    assert_one_member(
        envelope["members"].as_array().unwrap(),
        "prune-refused",
        &s1,
    );
}

/// A parked op prints its envelope too, and says it is not complete.
#[test]
fn json_a_parked_sync_is_not_complete() {
    let weave = weave();
    let s1 = seat(&weave, &weave.root, "s1");
    commit_note(&lib_dir(&s1), "seat\n");
    commit_note(&lib_dir(&weave.root), "primary\n");
    succeed(&weave.root, &["lock", "--commit"]);

    let out = run(&s1, &["land", "--history", "linear", "--json"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(s1.join(".rwv-op").exists(), "the conflict must park the op");
    let envelope: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "a parked op prints its envelope ({e}):\n{}",
            String::from_utf8_lossy(&out.stdout)
        )
    });
    assert_eq!(envelope["complete"], false, "{envelope:#}");
}

#[test]
fn json_a_clean_sync_is_complete() {
    let weave = weave();
    let s1 = seat_behind_a_drop(&weave);

    let stdout = succeed(&s1, &["land", "--json"]);
    let envelope: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(envelope["complete"], true, "{envelope:#}");
}

#[test]
fn json_under_two_workers_a_refused_prune_is_a_member_and_exits_1() {
    let weave = weave();
    let s1 = seat_with_an_unprunable_drop(&weave);

    let out = run(&s1, &["land", "--json", "-j", "2"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let envelope: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(envelope["complete"], true, "{envelope:#}");
    assert_one_member(
        envelope["members"].as_array().unwrap(),
        "prune-refused",
        &s1,
    );
}

#[test]
fn json_under_two_workers_carries_the_pruned_member() {
    let weave = weave();
    let s1 = seat_behind_a_drop(&weave);

    let stdout = succeed(&s1, &["land", "--json", "-j", "2"]);
    let envelope: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_one_member(envelope["members"].as_array().unwrap(), "pruned", &s1);
}

/// `rwv abort` of a landing that dropped a member lists the member again, over the
/// primary's clone the landing left.
#[test]
fn abort_after_a_landing_dropped_a_member_lists_it_again_over_the_clone_left() {
    let weave = weave();
    let s1 = seat_that_dropped_extra(&weave);
    let clone = common::under(&weave.root, EXTRA);
    let at = head(&clone);
    hold_what_status_hides(&weave);
    let mut land = common::rwv_std();
    land.args(["land", "--retire", "--allow-member-change", EXTRA])
        .current_dir(&s1);
    let held = common::pause::Paused::spawn(land, "landed", &weave.root.join("..").join("pause"))
        .expect("the landing is held before it releases its target");
    assert!(!names_extra(&weave.root));
    drop(held);

    succeed(&s1, &["abort"]);

    assert!(names_extra(&weave.root));
    assert_eq!(head(&clone), at);
    assert!(clone.join(".env").is_file());
}

/// A ref at the starting state namespace's own name in `lib`'s store, below which
/// git files no ref: the landing cannot file its starting states, so it stops
/// before anything moves, drops the ones it filed, and leaves no op in either
/// workspace. With the ref gone it lands.
#[test]
fn a_landing_that_cannot_file_a_savepoint_does_not_start() {
    let weave = weave();
    let s1 = seat(&weave, &weave.root, "s1");
    let lib = common::under(&s1, LIB);
    std::fs::write(lib.join("feature.txt"), "feature\n").unwrap();
    common::git_in(&lib, &["add", "feature.txt"]);
    common::commit_staged(&lib, "feature");
    let primary_lib = common::under(&weave.root, LIB);
    let before = common::git_in(&primary_lib, &["rev-parse", "main"]);
    let primary_project = common::git_in(project_dir(&weave.root), &["rev-parse", "HEAD"]);
    common::git_in(&primary_lib, &["update-ref", "refs/rwv/pre-op", "HEAD"]);

    let out = run(&s1, &["land", "--history", "linear"]);
    let stderr = common::cli::refused(&out, repoweave::refusal::RefusalKind::StartingStateUnfiled);
    assert!(
        stderr.contains("could not file its starting states, so it did not start"),
        "{stderr}"
    );
    assert_eq!(common::git_in(&primary_lib, &["rev-parse", "main"]), before);
    assert_eq!(
        common::git_in(project_dir(&weave.root), &["rev-parse", "HEAD"]),
        primary_project
    );
    for dir in [project_dir(&s1), project_dir(&weave.root)] {
        assert_eq!(
            common::git_in(&dir, &["for-each-ref", "refs/rwv/pre-op/"]),
            "",
            "{}",
            dir.display()
        );
    }
    for workspace in [&s1, &weave.root] {
        assert!(!workspace.join(".rwv-op").exists());
        assert!(!workspace.join(".rwv-op-lease").exists());
    }

    common::git_in(&primary_lib, &["update-ref", "-d", "refs/rwv/pre-op"]);
    succeed(&s1, &["land", "--history", "linear"]);
    assert!(common::git_in(&primary_lib, &["log", "--format=%s", "main"]).contains("feature"));
}

/// A seat's checkout of a dropped member keeps its submodule's store beside
/// its registration in the primary's clone, the only place a branch made
/// there is: the sync's prune keeps the checkout, naming it, and the removal
/// it offers that lets it go runs as printed.
#[test]
fn a_sync_keeps_a_dropped_checkout_whose_submodule_store_holds_what_no_remote_has() {
    let weave = weave();
    let sub = upstream_repo(&weave._tmp.path().join("upstream-sub"), "sub");
    add_and_commit(&weave.root, &weave.extra_url, "owned");
    let clone = common::under(&weave.root, EXTRA);
    common::git_in(
        &clone,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            &common::file_url(&sub),
            "sub",
        ],
    );
    common::git_in(&clone, &["commit", "-qm", "add sub"]);
    succeed(&weave.root, &["lock", "--commit"]);
    let s1 = seat(&weave, &weave.root, "s1");
    let seat_sub = common::under(&s1, EXTRA).join("sub");
    common::git_in(&seat_sub, &["commit", "--allow-empty", "-qm", "side-only"]);
    common::git_in(&seat_sub, &["branch", "side"]);
    common::git_in(&seat_sub, &["reset", "-q", "--hard", "HEAD~1"]);
    drop_and_commit(&weave.root, "drop extra");

    let out = run(&s1, &["sync"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains(&format!("{EXTRA}: prune skipped"))
            && stderr.contains("submodule sub: 1 commit (branch side)"),
        "{stderr}"
    );
    assert!(seat_sub.is_dir());

    let removal = stderr
        .split('`')
        .find(|quoted| quoted.starts_with("rwv ") && quoted.ends_with("--discard-unpublished"))
        .unwrap_or_else(|| panic!("the prune names the removal that lets it go: {stderr}"));
    let args: Vec<&str> = removal.split_whitespace().skip(1).collect();
    succeed(&s1, &args);
    assert!(!common::under(&s1, EXTRA).exists());
}

#[test]
fn a_sync_keeps_a_dropped_checkout_that_holds_a_clone_no_remote_has_the_work_of() {
    let weave = weave();
    add_and_commit(&weave.root, &weave.extra_url, "owned");
    let s1 = seat(&weave, &weave.root, "s1");
    let clone = common::under(&weave.root, EXTRA);
    std::fs::write(clone.join(".git/info/exclude"), "scratch/\n").unwrap();
    let nest = common::under(&s1, EXTRA).join("scratch/nest");
    std::fs::create_dir_all(nest.parent().unwrap()).unwrap();
    common::git_in(
        &s1,
        &["clone", "-q", &weave.extra_url, nest.to_str().unwrap()],
    );
    commit_note(&nest, "only here\n");
    drop_and_commit(&weave.root, "drop extra");

    let out = run(&s1, &["sync"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains(&format!("{EXTRA}: prune skipped"))
            && stderr.contains("clone scratch/nest: 1 commit (branch main)"),
        "{stderr}"
    );
    assert!(nest.is_dir());

    common::git_in(&nest, &["push", "-q", "origin", "HEAD:refs/heads/work"]);
    succeed(&s1, &["member", "remove", EXTRA, "--delete"]);
    assert!(!common::under(&s1, EXTRA).exists());
}

#[test]
fn a_refused_prune_names_the_remove_that_takes_the_checkout_once_what_refused_it_is_gone() {
    let weave = weave();
    let s1 = seat_with_an_unprunable_drop(&weave);

    let out = run(&s1, &["land"]);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    let advised = common::advised_command(&stderr, "rwv member remove");
    std::fs::remove_file(common::under(&s1, EXTRA).join("scratch.txt")).unwrap();
    let ran = common::run_advised(&advised, &s1);

    assert!(
        ran.status.success(),
        "`{advised}`: {}",
        common::cli::describe(&ran)
    );
    assert!(!common::under(&s1, EXTRA).exists());
}

#[test]
fn a_remove_delete_refused_for_unpublished_work_is_done_by_the_discard_it_names() {
    let weave = weave();
    add_and_commit(&weave.root, &weave.extra_url, "owned");
    commit_note(&common::under(&weave.root, EXTRA), "never published\n");

    let refused = run(&weave.root, &["member", "remove", EXTRA, "--delete"]);
    let stderr = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(!refused.status.success(), "{stderr}");
    assert!(common::under(&weave.root, EXTRA).exists());
    let advised = stderr
        .split('`')
        .find(|span| {
            span.starts_with("rwv member remove") && span.ends_with("--discard-unpublished")
        })
        .unwrap_or_else(|| panic!("the refusal names the discard: {stderr}"))
        .to_owned();
    let ran = common::run_advised(&advised, &weave.root);

    assert!(
        ran.status.success(),
        "`{advised}`: {}",
        common::cli::describe(&ran)
    );
    assert!(!common::under(&weave.root, EXTRA).exists());
}

#[test]
fn a_remove_delete_refused_for_a_raw_linked_checkout_is_done_after_the_removal_it_names() {
    let weave = weave();
    add_and_commit(&weave.root, &weave.extra_url, "owned");
    let raw = weave.root.parent().unwrap().join("extra-raw");
    common::git_in(
        common::under(&weave.root, EXTRA),
        &["worktree", "add", "-q", "--detach", &raw.to_string_lossy()],
    );

    let refused = run(&weave.root, &["member", "remove", EXTRA, "--delete"]);
    let stderr = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(!refused.status.success(), "{stderr}");
    assert!(common::under(&weave.root, EXTRA).exists(), "{stderr}");
    let advised = stderr
        .lines()
        .find_map(|line| line.strip_prefix("    git -C "))
        .map(|rest| format!("git -C {rest}"))
        .unwrap_or_else(|| panic!("the refusal prints the removal as a choice: {stderr}"));
    let removed = common::run_advised(&advised, &weave.root);
    assert!(
        removed.status.success(),
        "`{advised}`: {}",
        common::cli::describe(&removed)
    );
    assert!(!raw.exists());

    succeed(&weave.root, &["member", "remove", EXTRA, "--delete"]);
    assert!(!common::under(&weave.root, EXTRA).exists());
}

#[test]
fn a_create_refused_for_a_missing_canonical_clone_goes_through_after_the_update_it_names() {
    let weave = weave();
    std::fs::remove_dir_all(common::under(&weave.root, LIB)).unwrap();
    let create = ["workweave", "create", "--project", PROJECT, "seat"];

    let refused = run(&weave.root, &create);
    let stderr = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(!refused.status.success(), "{stderr}");
    let advised = common::advised_command(&stderr, "rwv update --project");
    let updated = common::run_advised(&advised, &weave.root);
    assert!(
        updated.status.success(),
        "`{advised}`: {}",
        common::cli::describe(&updated)
    );

    succeed(&weave.root, &create);
    assert!(common::under(&weave.root, LIB).join(".git").is_dir());
}

/// [`succeed`], with what it printed to either stream.
fn told(dir: &Path, args: &[&str]) -> String {
    let out = run(dir, args);
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "rwv {args:?}: {said}");
    said
}

const HELD: &str =
    "held nowhere else, as last fetched: 1 ignored file (.env); 1 ignored folder (dist/); \
                    1 hook (pre-commit); 1 hidden edit (README.md)";

/// Put in the primary's clone of [`EXTRA`] what git status does not show, and
/// what the project's tools write again beside it.
fn hold_what_status_hides(weave: &Weave) {
    let clone = common::under(&weave.root, EXTRA);
    std::fs::write(clone.join(".git/info/exclude"), ".env\ndist/\ntarget/\n").unwrap();
    std::fs::write(clone.join(".env"), "secret\n").unwrap();
    for built in ["dist", "target"] {
        std::fs::create_dir(clone.join(built)).unwrap();
        std::fs::write(clone.join(built).join("built"), "").unwrap();
    }
    std::fs::create_dir_all(clone.join(".git/hooks")).unwrap();
    std::fs::write(clone.join(".git/hooks/pre-commit"), "#!/bin/sh\n").unwrap();
    common::git_in(&clone, &["update-index", "--skip-worktree", "README.md"]);
    std::fs::write(clone.join("README.md"), "my work\n").unwrap();
}

/// `path` as rwv prints a left clone on every platform.
fn printed(path: &Path) -> String {
    path.to_str().unwrap().replace('\\', "/")
}

/// The clone stands whole, `said` names it and what it alone holds, and the
/// command `said` gives, run in `reader`, deletes it.
fn assert_left_whole_then_deleted_as_told(weave: &Weave, said: &str, reader: &Path) {
    let clone = common::under(&weave.root, EXTRA);
    let read = |file: &str| std::fs::read_to_string(clone.join(file)).unwrap();
    assert_eq!(read(".env"), "secret\n");
    assert_eq!(read("README.md"), "my work\n");
    assert_eq!(read(".git/hooks/pre-commit"), "#!/bin/sh\n");
    let at = printed(&clone);
    assert!(
        said.contains(&format!("{EXTRA}: its clone is left at {at}\n    {HELD}\n")),
        "{said}"
    );

    let line = common::advised_command(said, "rwv ");
    let ran = common::run_advised(&line, reader);
    let ending = String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success(), "`{line}`: {ending}");
    assert!(!clone.exists());
    let went = HELD.trim_start_matches("held nowhere else, as last fetched: ");
    assert!(ending.contains(&format!("With it went {went}")), "{ending}");
}

/// Hides in the checkout at `dir`, whose store is `store`, an ignored file, a hook
/// and an edit.
fn hide_three(dir: &Path, store: &Path) {
    std::fs::create_dir_all(store.join("info")).unwrap();
    std::fs::write(store.join("info/exclude"), ".env\ntarget/\n").unwrap();
    std::fs::write(dir.join(".env"), "secret\n").unwrap();
    std::fs::create_dir(dir.join("target")).unwrap();
    std::fs::write(dir.join("target/built"), "").unwrap();
    std::fs::create_dir_all(store.join("hooks")).unwrap();
    std::fs::write(store.join("hooks/pre-commit"), "#!/bin/sh\n").unwrap();
    common::git_in(dir, &["update-index", "--skip-worktree", "README.md"]);
    std::fs::write(dir.join("README.md"), "my work\n").unwrap();
}

#[test]
fn what_status_hides_in_the_submodules_and_clones_of_a_left_clone_is_named() {
    let weave = weave();
    let upstream = weave._tmp.path().join("upstream-sub");
    let of_submodules = |within: &Path, args: &[&str]| {
        let allowed = ["-c", "protocol.file.allow=always", "submodule"];
        common::git_in(within, &[&allowed[..], args].concat());
    };
    let submodule = |within: &Path, of: &Path, at: &str| {
        of_submodules(within, &["add", "-q", &common::file_url(of), at]);
        common::git_in(within, &["commit", "-qm", at]);
    };
    let inner = upstream_repo(&upstream, "inner");
    let sub = upstream_repo(&upstream, "sub");
    submodule(&sub, &inner, "inner");
    let extra = weave._tmp.path().join("upstream/owner/extra");
    submodule(&extra, &sub, "sub");
    submodule(&extra, &inner, "gone");
    let s1 = seat_that_dropped_extra(&weave);
    let clone = common::under(&weave.root, EXTRA);
    of_submodules(&clone, &["update", "-q", "--init", "--recursive"]);
    let modules = clone.join(".git/modules");
    hide_three(&clone.join("sub"), &modules.join("sub"));
    hide_three(&clone.join("sub/inner"), &modules.join("sub/modules/inner"));
    std::fs::write(modules.join("gone/hooks/pre-push"), "#!/bin/sh\n").unwrap();
    common::git_in(&clone, &["submodule", "deinit", "-q", "-f", "gone"]);
    for at in ["vendored", "target/fetched"] {
        let url = common::file_url(&inner);
        common::git_in(&clone, &["clone", "-q", &url, at]);
        let store = clone.join(at).join(".git");
        hide_three(&clone.join(at), &store);
    }
    std::fs::write(clone.join(".git/info/exclude"), "vendored/\ntarget/\n").unwrap();

    let said = told(&s1, &["land", "--allow-member-change", EXTRA]);

    let three = "1 ignored file (.env), 1 hook (pre-commit), 1 hidden edit (README.md)";
    let went = format!(
        "1 ignored folder (vendored/); submodule sub: {three}; submodule sub/inner: {three}; \
         clone vendored: {three}; submodule .git/modules/gone: 1 hook (pre-push)"
    );
    assert!(
        said.contains(&format!("held nowhere else, as last fetched: {went}\n")),
        "no `{went}`: {said}"
    );
    let ran = common::run_advised(&common::advised_command(&said, "rwv "), &s1);
    let ending = String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success(), "{ending}");
    assert!(
        ending.contains(&format!("With it went {went}\n")),
        "{ending}"
    );
}

#[test]
fn what_goes_with_a_member_named_as_a_tools_output_is_named() {
    let weave = weave();
    let upstream = upstream_repo(&weave._tmp.path().join("upstream"), "target");
    add_and_commit(&weave.root, &common::file_url(&upstream), "owned");
    let clone = common::under(&weave.root, "local/owner/target");
    hide_three(&clone, &clone.join(".git"));

    let said = told(
        &weave.root,
        &["member", "remove", "local/owner/target", "--delete"],
    );

    let went = "With it went 1 ignored file (.env); 1 hook (pre-commit); 1 hidden edit (README.md)";
    assert!(said.contains(went), "{said}");
}

/// A seat forked from the primary that has taken [`EXTRA`] off the list, its own
/// checkout with it.
fn seat_that_dropped_extra(weave: &Weave) -> PathBuf {
    add_and_commit(&weave.root, &weave.extra_url, "owned");
    let s1 = seat(weave, &weave.root, "s1");
    succeed(&s1, &["member", "remove", EXTRA, "--delete"]);
    s1
}

#[test]
fn a_landing_leaves_the_primarys_clone_of_a_member_it_drops() {
    let weave = weave();
    let s1 = seat_that_dropped_extra(&weave);
    hold_what_status_hides(&weave);

    let said = told(&s1, &["land", "--allow-member-change", EXTRA]);

    assert_left_whole_then_deleted_as_told(&weave, &said, &s1);
}

#[test]
fn json_records_the_clone_a_landing_left() {
    let weave = weave();
    let s1 = seat_that_dropped_extra(&weave);
    hold_what_status_hides(&weave);

    let members = members_of(&s1, &["land", "--allow-member-change", EXTRA, "--json"]);

    assert_one_member(&members, "left", &weave.root);
    let held = HELD.trim_start_matches("held nowhere else, as last fetched: ");
    let held: Vec<&str> = held.split("; ").collect();
    assert_eq!(members[0]["holds"], serde_json::json!(held));
    assert_eq!(members[0]["listed_by"], serde_json::json!([]));
    let line = members[0]["remove"].as_str().unwrap();
    assert!(
        line.ends_with(&format!("member remove {EXTRA} --delete")),
        "{line}"
    );
}

/// The clone a landing left is on no list: each verb goes on beside it, and
/// `member add` takes it back as it stands.
#[test]
fn a_left_clone_is_in_no_verbs_way_and_member_add_takes_it_back() {
    let weave = weave();
    let s1 = seat_that_dropped_extra(&weave);
    hold_what_status_hides(&weave);
    succeed(&s1, &["land", "--allow-member-change", EXTRA]);

    for args in [&["lock", "--commit"][..], &["update"], &["status"]] {
        succeed(&weave.root, args);
    }
    commit_note(&common::under(&s1, LIB), "more\n");
    succeed(&s1, &["lock", "--commit"]);
    let second = succeed(&s1, &["land"]);
    assert!(!second.contains(EXTRA), "{second}");
    let doctor = run(&weave.root, &["doctor", "--all"]);
    let findings = String::from_utf8_lossy(&doctor.stdout).into_owned();
    assert!(findings.contains("orphaned-clone"), "{findings}");

    succeed(
        &weave.root,
        &["member", "add", &weave.extra_url, "--role", "owned"],
    );
    assert!(names_extra(&weave.root));
    let clone = common::under(&weave.root, EXTRA);
    assert_eq!(
        std::fs::read_to_string(clone.join(".env")).unwrap(),
        "secret\n"
    );
    assert_eq!(
        std::fs::read_to_string(clone.join("README.md")).unwrap(),
        "my work\n"
    );
}

#[test]
fn a_sync_that_merges_a_branch_leaves_the_primarys_clone_of_a_member_it_drops() {
    let weave = weave();
    let _s1 = seat_that_dropped_extra(&weave);
    hold_what_status_hides(&weave);

    let said = told(&weave.root, &["sync", "--from", "app--s1"]);

    assert_left_whole_then_deleted_as_told(&weave, &said, &weave.root);
}

/// The primary, on a feature of `main`, once `main` has dropped [`EXTRA`].
fn primary_behind_a_drop() -> Weave {
    let weave = weave();
    succeed(&weave.root, &["branch", "set-history", "linear"]);
    let s1 = seat_that_dropped_extra(&weave);
    succeed(&weave.root, &["branch", "create", "feat"]);
    succeed(&s1, &["land", "--allow-member-change", EXTRA]);
    hold_what_status_hides(&weave);
    commit_note(&project_dir(&weave.root), "mine\n");
    weave
}

#[test]
fn a_sync_leaves_the_primarys_clone_of_a_member_the_target_dropped() {
    let weave = primary_behind_a_drop();

    let said = told(&weave.root, &["sync"]);

    assert_left_whole_then_deleted_as_told(&weave, &said, &weave.root);
}

#[test]
fn a_landing_from_the_primary_leaves_its_clone_of_a_member_the_target_dropped() {
    let weave = primary_behind_a_drop();

    let said = told(&weave.root, &["land", "--history", "linear"]);

    assert_left_whole_then_deleted_as_told(&weave, &said, &weave.root);
}

/// The primary's project once its upstream has dropped [`EXTRA`].
fn primary_with_an_upstream_that_dropped() -> Weave {
    let weave = weave();
    add_and_commit(&weave.root, &weave.extra_url, "owned");
    let project = project_dir(&weave.root);
    let origin = weave.root.join("../project-origin.git");
    let origin = origin.to_str().unwrap();
    common::git_in(&weave.root, &["init", "-q", "--bare", "-b", "main", origin]);
    common::git_in(&project, &["remote", "add", "origin", origin]);
    common::git_in(&project, &["push", "-q", "-u", "origin", "main"]);
    let with = head(&project);
    drop_and_commit(&weave.root, "drop extra");
    common::git_in(&project, &["push", "-q", "origin", "main"]);
    common::git_in(&project, &["reset", "-q", "--hard", &with]);
    hold_what_status_hides(&weave);
    weave
}

#[test]
fn a_pull_leaves_the_primarys_clone_of_a_member_the_upstream_dropped() {
    let weave = primary_with_an_upstream_that_dropped();

    let said = told(&weave.root, &["pull"]);

    assert_left_whole_then_deleted_as_told(&weave, &said, &weave.root);
}

#[test]
fn a_pull_that_merges_or_resets_leaves_the_primarys_clone_of_a_member_the_upstream_dropped() {
    for how in ["--merge-upstream", "--reset-to-upstream"] {
        let weave = primary_with_an_upstream_that_dropped();
        commit_note(&project_dir(&weave.root), "mine\n");

        let said = told(&weave.root, &["pull", how]);

        assert_left_whole_then_deleted_as_told(&weave, &said, &weave.root);
    }
}

#[test]
fn json_records_the_clone_a_pull_left() {
    let weave = primary_with_an_upstream_that_dropped();

    let envelope: serde_json::Value =
        serde_json::from_str(&succeed(&weave.root, &["pull", "--json"])).unwrap();

    let left = &envelope["project"]["left"];
    assert_eq!(left[0]["path"], EXTRA, "{envelope:#}");
    assert_eq!(left[0]["holds"][0], "1 ignored file (.env)", "{envelope:#}");
}

#[test]
fn a_clone_another_project_lists_is_left_without_the_line_that_deletes_it() {
    let weave = weave();
    let s1 = seat_that_dropped_extra(&weave);
    let other = weave.root.join("projects/other");
    std::fs::create_dir(&other).unwrap();
    std::fs::copy(
        project_dir(&weave.root).join("rwv.toml"),
        other.join("rwv.toml"),
    )
    .unwrap();

    let said = told(&s1, &["land", "--allow-member-change", EXTRA]);

    let at = common::under(&weave.root, EXTRA);
    let line = format!(
        "{EXTRA}: its clone is left at {}, which other lists\n",
        printed(&at)
    );
    assert!(said.contains(&line), "{said}");
    assert!(!said.contains("--delete"), "{said}");
    assert!(at.is_dir());
}
