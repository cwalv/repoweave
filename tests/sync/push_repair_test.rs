//! The repairs the push and fetch reports print, run as printed: each test
//! reaches a state through the shipped binary, takes the command from the
//! output, runs it, and shows the state gone.

use crate::common;
use repoweave::diagnosis::State;
use std::path::Path;
use std::process::Output;

fn advance(dir: &Path, file: &str) -> String {
    std::fs::write(dir.join(file), file).unwrap();
    common::git_in(dir, &["add", "."]);
    common::git_in(dir, &["commit", "-qm", file]);
    common::git_in(dir, &["rev-parse", "HEAD"])
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn judges(text: &str, state: State) -> bool {
    text.lines().any(|l| common::cli::is_judged_line(l, state))
}

/// The command a `choices:` block prints, as printed: the first indented line
/// that starts with `prefix`.
fn printed(text: &str, prefix: &str) -> String {
    text.lines()
        .filter(|l| l.starts_with("    "))
        .map(str::trim)
        .find(|l| l.starts_with(prefix))
        .unwrap_or_else(|| panic!("no `{prefix}...` choice is printed in:\n{text}"))
        .to_owned()
}

fn project_dir(ws: &common::PushWorkspace) -> std::path::PathBuf {
    ws.workspace.join("projects").join(&ws.project_name)
}

fn member_dir(ws: &common::PushWorkspace) -> std::path::PathBuf {
    ws.workspace.join("local/org/a")
}

fn feature_with_work(ws: &common::PushWorkspace, name: &str) {
    let project_dir = project_dir(ws);
    common::git_in(&project_dir, &["checkout", "-qb", name]);
    common::record_feature(&project_dir, name, "main");
    common::cli::succeed(&["update"], &ws.workspace);
    advance(&member_dir(ws), "work.txt");
    common::cli::succeed(&["lock", "--commit"], &ws.workspace);
}

/// Publish `branch` of the member with an upstream, delete it on the remote,
/// prune, and commit on it: its push branch is gone with work on it.
fn gone_with_work(ws: &common::PushWorkspace, branch: &str) {
    let member = member_dir(ws);
    common::git_in(&member, &["push", "-q", "-u", "origin", branch]);
    common::git_in(&ws.manifest_bares[0].1, &["branch", "-D", branch]);
    common::git_in(&member, &["fetch", "-q", "--prune", "origin"]);
    advance(&member, "after-gone.txt");
    common::cli::succeed(&["lock", "--commit"], &ws.workspace);
}

fn advance_remote_main(ws: &common::PushWorkspace, bare: &Path, dir: &str) {
    let other = ws._tmp.path().join(dir);
    common::git_in(
        ws._tmp.path(),
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    common::git_in(&other, &["config", "user.email", "c@c"]);
    common::git_in(&other, &["config", "user.name", "C"]);
    advance(&other, "theirs.txt");
    common::git_in(&other, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
}

fn remote_branch(bare: &Path, branch: &str) -> Option<String> {
    let out = common::git()
        .args([
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/heads/{branch}"),
        ])
        .current_dir(bare)
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8(out.stdout).unwrap().trim().to_owned())
}

/// A feature's member branch whose push branch was deleted on the remote is
/// skipped by `rwv push` as `push-branch gone`. The printed `rwv push --repo`
/// has to publish the branch again; if it did not, the work on it would stay
/// reported as gone after the operator followed the advice.
#[test]
fn a_gone_push_branch_is_published_again_by_the_printed_push_repo() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    feature_with_work(&ws, "x");
    gone_with_work(&ws, "x");

    let out = common::cli::run(&["push"], &ws.workspace);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        common::cli::describe(&out)
    );
    let text = stderr(&out);
    assert!(judges(&text, State::PushBranchGone), "{text}");
    assert_eq!(remote_branch(&ws.manifest_bares[0].1, "x"), None);

    let advised = printed(&text, "rwv push --repo ");
    let run = common::run_advised(&advised, &ws.workspace);
    assert!(run.status.success(), "{}", common::cli::describe(&run));
    assert_eq!(
        remote_branch(&ws.manifest_bares[0].1, "x"),
        Some(common::git_in(member_dir(&ws), &["rev-parse", "HEAD"]))
    );

    let status = common::cli::succeed(&["status"], &ws.workspace);
    assert!(
        !judges(&stderr(&status), State::PushBranchGone),
        "{}",
        common::cli::describe(&status)
    );
    common::cli::succeed(&["push"], &ws.workspace);
}

/// A declared branch whose push branch is gone offers `rwv member set-branch`.
/// Declaring `main` in its place has to stop the report: the member is no
/// longer following the branch the remote lost.
#[test]
fn a_gone_declared_branch_stops_being_gone_once_the_printed_set_branch_declares_another() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = project_dir(&ws);
    common::git_in(member_dir(&ws), &["switch", "-qc", "dev"]);
    let manifest = std::fs::read_to_string(project_dir.join("rwv.toml")).unwrap();
    std::fs::write(
        project_dir.join("rwv.toml"),
        manifest.replace("branch = \"main\"", "branch = \"dev\""),
    )
    .unwrap();
    common::git_in(&project_dir, &["commit", "-qam", "declare dev"]);
    gone_with_work(&ws, "dev");

    let out = common::cli::run(&["push"], &ws.workspace);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        common::cli::describe(&out)
    );
    let text = stderr(&out);
    assert!(judges(&text, State::PushBranchGone), "{text}");

    let before = common::doctor_findings(&ws.workspace);
    let advised = printed(&text, "rwv member set-branch ").replace("<b>", "main");
    let run = common::run_advised(&advised, &ws.workspace);
    assert!(run.status.success(), "{}", common::cli::describe(&run));

    let status = common::cli::succeed(&["status"], &ws.workspace);
    assert!(
        !judges(&stderr(&status), State::PushBranchGone),
        "{}",
        common::cli::describe(&status)
    );
    common::assert_no_new_findings(&ws.workspace, &before);
}

/// The project branch is behind its remote after another machine published:
/// `rwv push` skips it and reports `push-branch behind`, exit 0. The printed
/// `rwv pull` has to take the commit in, after which the push reports nothing.
#[test]
fn a_behind_project_branch_is_taken_in_by_the_printed_pull() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    common::cli::succeed(&["push"], &ws.workspace);
    advance_remote_main(&ws, &ws.project_bare, "theirs");
    common::git_in(project_dir(&ws), &["fetch", "-q", "origin"]);

    let out = common::cli::succeed(&["push"], &ws.workspace);
    let text = stderr(&out);
    assert!(judges(&text, State::PushBranchBehind), "{text}");
    let project_tip = || common::git_in(project_dir(&ws), &["rev-parse", "HEAD"]);
    let remote_tip = common::git_in(&ws.project_bare, &["rev-parse", "main"]);
    assert_ne!(project_tip(), remote_tip);

    let before = common::doctor_findings(&ws.workspace);
    let run = common::run_advised(&printed(&text, "rwv pull"), &ws.workspace);
    assert!(run.status.success(), "{}", common::cli::describe(&run));
    assert_eq!(project_tip(), remote_tip);

    let again = common::cli::succeed(&["push"], &ws.workspace);
    assert!(
        !judges(&stderr(&again), State::PushBranchBehind),
        "{}",
        common::cli::describe(&again)
    );
    common::assert_no_new_findings(&ws.workspace, &before);
}

/// A member behind its remote is skipped with `push-branch behind` and an
/// `rwv update --remote --repo` choice. Run as printed it takes the commit in
/// and the report is gone; the relock it leaves uncommitted is the next
/// printed step, and after it the push is clean.
#[test]
fn a_behind_member_is_taken_in_by_the_printed_update_remote() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    advance_remote_main(&ws, &ws.manifest_bares[0].1, "theirs");
    common::git_in(member_dir(&ws), &["fetch", "-q", "origin"]);

    let out = common::cli::succeed(&["push"], &ws.workspace);
    let text = stderr(&out);
    assert!(judges(&text, State::PushBranchBehind), "{text}");

    let run = common::run_advised(
        &printed(&text, "rwv update --remote --repo "),
        &ws.workspace,
    );
    assert!(run.status.success(), "{}", common::cli::describe(&run));
    let remote_tip = common::git_in(&ws.manifest_bares[0].1, &["rev-parse", "main"]);
    assert_eq!(
        common::git_in(member_dir(&ws), &["rev-parse", "HEAD"]),
        remote_tip
    );

    let next = common::cli::run(&["push"], &ws.workspace);
    let next_text = stderr(&next);
    assert!(!judges(&next_text, State::PushBranchBehind), "{next_text}");
    let relock = common::run_advised(&printed(&next_text, "rwv lock --commit"), &ws.workspace);
    assert!(
        relock.status.success(),
        "{}",
        common::cli::describe(&relock)
    );
    let pushed = common::cli::succeed(&["push"], &ws.workspace);
    assert!(
        !judges(&stderr(&pushed), State::PushBranchBehind),
        "{}",
        common::cli::describe(&pushed)
    );
}

/// A lock pinning a commit the checkout no longer holds and no remote has is
/// `pin off remote` on `rwv fetch`, offering `rwv member pin <m> <rev>
/// --commit`. Pinning the checkout's tip by name has to end the report.
#[test]
fn a_pin_off_the_remote_is_repinned_by_the_printed_member_pin() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let member = member_dir(&ws);
    advance(&member, "x.txt");
    common::cli::succeed(&["lock", "--commit"], &ws.workspace);
    common::git_in(&member, &["reset", "-q", "--hard", "HEAD~1"]);

    let out = common::cli::succeed(&["fetch"], &ws.workspace);
    let text = stdout(&out);
    assert!(judges(&text, State::PinOffRemote), "{text}");

    let before = common::doctor_findings(&ws.workspace);
    let advised = printed(&text, "rwv member pin ").replace("<rev>", "HEAD");
    let run = common::run_advised(&advised, &ws.workspace);
    assert!(run.status.success(), "{}", common::cli::describe(&run));

    let again = common::cli::succeed(&["fetch"], &ws.workspace);
    assert!(
        !judges(&stdout(&again), State::PinOffRemote),
        "{}",
        common::cli::describe(&again)
    );
    common::assert_no_new_findings(&ws.workspace, &before);
}

/// A feature's lock pins a member commit that is on no remote: `rwv fetch`
/// reports `pin off remote` offering `rwv push --repo`. Run as printed, the
/// push has to publish the pin, so the next fetch finds it on the remote.
#[test]
fn a_features_pin_off_the_remote_is_published_by_the_printed_push_repo() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    feature_with_work(&ws, "x");

    let out = common::cli::succeed(&["fetch"], &ws.workspace);
    let text = stdout(&out);
    assert!(judges(&text, State::PinOffRemote), "{text}");

    let run = common::run_advised(&printed(&text, "rwv push --repo "), &ws.workspace);
    assert!(run.status.success(), "{}", common::cli::describe(&run));

    let again = common::cli::succeed(&["fetch"], &ws.workspace);
    assert!(
        !judges(&stdout(&again), State::PinOffRemote),
        "{}",
        common::cli::describe(&again)
    );
}

/// A range whose first project commit pinned a member commit that no branch
/// holds, and whose tip hand-locks back to the base, is `pin held by no
/// branch`: reported, exit 0. The printed `git push <remote> <sha>:refs/heads/
/// <name>` has to give the commit a branch, so the next push is silent.
#[test]
fn a_pin_held_by_no_branch_is_published_by_the_printed_git_push() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let member = member_dir(&ws);
    let project = project_dir(&ws);
    advance(&member, "x.txt");
    common::cli::succeed(&["lock", "--commit"], &ws.workspace);
    common::git_in(&member, &["reset", "-q", "--hard", "HEAD~1"]);
    let base = common::git_in(&member, &["rev-parse", "HEAD"]);
    common::fixture_lock(
        &project,
        &[(
            "local/org/a",
            &common::file_url(&ws.manifest_bares[0].1),
            &base,
        )],
    );
    common::git_in(&project, &["commit", "-qam", "hand lock back"]);

    let out = common::cli::succeed(&["push"], &ws.workspace);
    let text = stderr(&out);
    assert!(judges(&text, State::PinHeldByNoBranch), "{text}");

    let advised = printed(&text, "git -C ").replace("<name>", "kept");
    let run = common::run_advised(&advised, &ws.workspace);
    assert!(run.status.success(), "{}", common::cli::describe(&run));
    assert!(remote_branch(&ws.manifest_bares[0].1, "kept").is_some());

    let again = common::cli::succeed(&["push"], &ws.workspace);
    assert!(
        !judges(&stderr(&again), State::PinHeldByNoBranch),
        "{}",
        common::cli::describe(&again)
    );
}

/// A project branch whose lock lacks an entry for a member the push does not
/// act on is refused as `publish no pin`. The printed `rwv member pin` has to
/// give the member a pin, after which the project branch is published.
#[test]
fn a_publish_with_no_pin_is_published_after_the_printed_member_pin() {
    let ws = common::build_workspace(
        "alpha",
        &[("local/org/a", "owned"), ("local/org/b", "dependency")],
    );
    let project = project_dir(&ws);
    let base = common::git_in(member_dir(&ws), &["rev-parse", "HEAD"]);
    common::fixture_lock(
        &project,
        &[(
            "local/org/a",
            &common::file_url(&ws.manifest_bares[0].1),
            &base,
        )],
    );
    common::git_in(&project, &["commit", "-qam", "lock without b"]);
    let before = remote_branch(&ws.project_bare, "main");

    let out = common::cli::run(&["push"], &ws.workspace);
    let text = stderr(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(judges(&text, State::PublishNoPin), "{text}");
    assert_eq!(remote_branch(&ws.project_bare, "main"), before);

    let advised = printed(&text, "rwv member pin ").replace("<rev>", "main");
    let run = common::run_advised(&advised, &ws.workspace);
    assert!(run.status.success(), "{}", common::cli::describe(&run));

    common::cli::succeed(&["push"], &ws.workspace);
    assert_eq!(
        remote_branch(&ws.project_bare, "main"),
        Some(common::git_in(&project, &["rev-parse", "HEAD"]))
    );
}

/// A remote that refuses the records branch takes the project branch all the
/// same: `publish records rejected` is a fact, reported with exit 0, and no
/// choice is printed.
#[test]
fn a_rejected_records_branch_is_reported_and_the_project_branch_published() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    common::refuse_pushes_to(&ws.project_bare, "refs/heads/rwv-records");
    advance(&member_dir(&ws), "x.txt");
    common::cli::succeed(&["lock", "--commit"], &ws.workspace);

    let out = common::cli::run(&["push"], &ws.workspace);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        common::cli::describe(&out)
    );
    let text = stderr(&out);
    assert!(judges(&text, State::PublishRecordsRejected), "{text}");
    assert!(!text.contains("choices:"), "{text}");
    assert_eq!(
        remote_branch(&ws.project_bare, "main"),
        Some(common::git_in(project_dir(&ws), &["rev-parse", "HEAD"]))
    );
    assert_eq!(remote_branch(&ws.project_bare, "rwv-records"), None);
}

/// A merge settled by hand pins neither side's member commit: `pin unmerged`
/// refuses the push and prints `rwv member pin`. Re-pinning backward by name
/// waives the merge, and the next push reports `pin waived`, a fact with
/// exit 0 and no choice.
#[test]
fn a_waived_merge_is_reported_as_a_fact_and_the_push_goes_on() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let member = member_dir(&ws);
    let project = project_dir(&ws);
    let base = common::git_in(&member, &["rev-parse", "HEAD"]);
    common::git_in(&member, &["branch", "side"]);
    let ours = advance(&member, "ours.txt");
    common::git_in(&member, &["switch", "-q", "side"]);
    let theirs = advance(&member, "theirs.txt");
    common::git_in(&member, &["switch", "-q", "main"]);
    let (_, bare) = &ws.manifest_bares[0];
    let relock = |sha: &str| {
        common::fixture_lock(&project, &[("local/org/a", &common::file_url(bare), sha)]);
        common::git_in(&project, &["commit", "-qam", &format!("lock {sha}")]);
    };
    common::git_in(&project, &["branch", "other"]);
    relock(&ours);
    common::git_in(&project, &["switch", "-q", "other"]);
    relock(&theirs);
    common::git_in(&project, &["switch", "-q", "main"]);
    let merged = common::git()
        .args(["merge", "--no-edit", "other"])
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(!merged.status.success(), "the two locks conflict");
    common::git_in(&project, &["checkout", "--ours", "--", "rwv.lock"]);
    common::git_in(&project, &["add", "rwv.lock"]);
    common::git_in(&project, &["commit", "-q", "--no-edit"]);

    let out = common::cli::run(&["push"], &ws.workspace);
    let text = common::cli::refused(&out, State::PinUnmerged);
    let advised = printed(&text, "rwv member pin ").replace("<rev>", &base);
    let run = common::run_advised(&advised, &ws.workspace);
    assert!(run.status.success(), "{}", common::cli::describe(&run));

    common::git_in(&member, &["reset", "-q", "--hard", &base]);
    let again = common::cli::succeed(&["push"], &ws.workspace);
    let again_text = stderr(&again);
    assert!(judges(&again_text, State::PinWaived), "{again_text}");
    assert!(!again_text.contains("choices:"), "{again_text}");
}

/// A member advanced past its pin refuses the push; the printed `rwv lock
/// --commit` records it, and the push that follows is not refused for it.
#[test]
fn a_member_past_its_pin_is_recorded_by_the_printed_lock_commit_and_the_push_goes_through() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    advance(&member_dir(&ws), "past-the-pin.txt");

    let refused = common::cli::run(&["push"], &ws.workspace);
    let text = stderr(&refused);
    assert!(!refused.status.success(), "{text}");
    let run = common::run_advised(&printed(&text, "rwv lock --commit"), &ws.workspace);
    assert!(run.status.success(), "{}", common::cli::describe(&run));

    let pushed = common::cli::succeed(&["push"], &ws.workspace);
    assert_eq!(
        common::git_in(&ws.manifest_bares[0].1, &["rev-parse", "main"]),
        common::git_in(&member_dir(&ws), &["rev-parse", "HEAD"]),
        "{}",
        common::cli::describe(&pushed)
    );
}

/// A relock left uncommitted refuses the push; the printed `rwv lock --commit`
/// commits it, and the push that follows publishes the project.
#[test]
fn an_uncommitted_relock_is_committed_by_the_printed_lock_commit_and_the_push_goes_through() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    advance(&member_dir(&ws), "past-the-pin.txt");
    common::cli::succeed(&["lock"], &ws.workspace);

    let refused = common::cli::run(&["push"], &ws.workspace);
    let text = stderr(&refused);
    assert!(!refused.status.success(), "{text}");
    let run = common::run_advised(&printed(&text, "rwv lock --commit"), &ws.workspace);
    assert!(run.status.success(), "{}", common::cli::describe(&run));
    assert_eq!(
        common::git_in(&project_dir(&ws), &["status", "--porcelain"]),
        ""
    );

    common::cli::succeed(&["push"], &ws.workspace);
    assert_eq!(
        common::git_in(&ws.project_bare, &["rev-parse", "main"]),
        common::git_in(&project_dir(&ws), &["rev-parse", "HEAD"])
    );
}
