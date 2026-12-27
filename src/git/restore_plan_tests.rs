//! A checkout's restore planned, then executed: the outcome is the one the
//! plan named, and a plan the checkout moved under writes nothing there.

use super::*;
use crate::op_state::SavepointKey;
use crate::vcs::{Attribution, RemoteTracking, VerifiedRestoreOutcome};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_command()
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn repo() -> tempfile::TempDir {
    let tmp = crate::tempdir().unwrap();
    let p = tmp.path();
    git(p, &["init", "-q", "-b", "main"]);
    git(p, &["config", "user.email", "t@t"]);
    git(p, &["config", "user.name", "T"]);
    std::fs::write(p.join("f"), "1").unwrap();
    git(p, &["add", "."]);
    git(p, &["commit", "-qm", "base"]);
    tmp
}

fn commit(p: &Path, name: &str) -> CommitId {
    std::fs::write(p.join(name), name).unwrap();
    git(p, &["add", "."]);
    git(p, &["commit", "-qm", name]);
    head(p)
}

fn head(p: &Path) -> CommitId {
    GitVcs.head_revision(p).unwrap().id().clone()
}

fn key() -> SavepointKey {
    SavepointKey::Op("1779769917405921588".parse().unwrap())
}

fn named(plan: &CheckoutRestorePlan) -> String {
    match plan {
        CheckoutRestorePlan::NoSavepoint => "NoSavepoint".to_owned(),
        CheckoutRestorePlan::LeaveStopped { .. } => "LeftStopped".to_owned(),
        CheckoutRestorePlan::Untouched { .. } => "Untouched".to_owned(),
        CheckoutRestorePlan::Reset { .. } => "Restored".to_owned(),
        CheckoutRestorePlan::Cancel { then, .. } => format!("Canceled({})", named(then)),
        CheckoutRestorePlan::SwitchBack { then, .. } => format!("SwitchedBack({})", named(then)),
        CheckoutRestorePlan::Blocked(outcome) => shape(outcome),
    }
}

fn shape(outcome: &VerifiedRestoreOutcome) -> String {
    match outcome {
        VerifiedRestoreOutcome::Kept { then, .. } => shape(then),
        VerifiedRestoreOutcome::Canceled { then, .. } => format!("Canceled({})", shape(then)),
        VerifiedRestoreOutcome::SwitchedBack { then, .. } => {
            format!("SwitchedBack({})", shape(then))
        }
        other => format!("{other:?}")
            .split([' ', '{', '('])
            .next()
            .unwrap()
            .to_owned(),
    }
}

/// Plan, then execute, and require the outcome the plan named; returns it.
fn planned_then_run(
    p: &Path,
    attribution: &Attribution<'_>,
    expect: &str,
) -> VerifiedRestoreOutcome {
    let plan = GitVcs
        .plan_checkout_restore(p, &key(), attribution)
        .unwrap();
    let seen = super::handle::open(p).unwrap().view().unwrap();
    assert_eq!(named(&plan), expect, "the plan: {plan:?}");
    let outcome = super::restore::restore_one(p, &key(), &plan, &seen).unwrap();
    assert_eq!(shape(&outcome), expect, "the outcome: {outcome:?}");
    outcome
}

#[test]
fn a_checkout_at_its_savepoint_is_untouched() {
    let p = repo();
    GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    planned_then_run(p.path(), &Attribution::default(), "Untouched");
}

#[test]
fn a_tip_the_savepoint_reaches_is_reset_keeping_nothing() {
    let p = repo();
    commit(p.path(), "ahead");
    let saved = GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    git(p.path(), &["reset", "-q", "--keep", "HEAD~1"]);
    let outcome = planned_then_run(p.path(), &Attribution::default(), "Restored");
    assert_eq!(outcome, VerifiedRestoreOutcome::Restored);
    assert_eq!(&head(p.path()), saved.id());
}

#[test]
fn a_tip_another_branch_reaches_is_reset_keeping_nothing() {
    let p = repo();
    let saved = GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    commit(p.path(), "also on another branch");
    git(p.path(), &["branch", "other"]);
    let outcome = planned_then_run(p.path(), &Attribution::default(), "Restored");
    assert_eq!(outcome, VerifiedRestoreOutcome::Restored);
    assert_eq!(&head(p.path()), saved.id());
}

#[test]
fn a_tip_only_a_remote_tracking_branch_reaches_is_reset_keeping_nothing() {
    let p = repo();
    let saved = GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    commit(p.path(), "pushed");
    git(
        p.path(),
        &["fetch", "-q", ".", "HEAD:refs/remotes/mirror/main"],
    );
    let outcome = planned_then_run(p.path(), &Attribution::default(), "Restored");
    assert_eq!(outcome, VerifiedRestoreOutcome::Restored);
    assert_eq!(&head(p.path()), saved.id());
}

#[test]
fn a_tip_holding_a_commit_nothing_else_reaches_is_kept_in_the_branch_slot_whoever_made_it() {
    let p = repo();
    let saved = GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    let tip = commit(p.path(), "resolved by hand");
    let outcome = planned_then_run(p.path(), &Attribution::default(), "Restored");
    let VerifiedRestoreOutcome::Kept { kept, .. } = &outcome else {
        panic!("{outcome:?}");
    };
    let [slot] = kept.as_slice() else {
        panic!("{outcome:?}");
    };
    assert_eq!(slot.backup().name.as_str(), "main/aborted");
    assert_eq!(slot.backup().tip.id(), &tip);
    assert_eq!(&head(p.path()), saved.id());
}

#[test]
fn a_second_restore_overwrites_the_branch_slot() {
    let p = repo();
    let saved = GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    commit(p.path(), "first");
    planned_then_run(p.path(), &Attribution::default(), "Restored");
    GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    let second = commit(p.path(), "second");
    planned_then_run(p.path(), &Attribution::default(), "Restored");
    let listed = crate::views::Views::new()
        .listed_backups(&GitVcs, p.path(), RemoteTracking::Counted)
        .unwrap();
    let slots: Vec<_> = listed
        .iter()
        .map(|b| (b.backup.name.as_str().to_owned(), b.backup.tip.id().clone()))
        .collect();
    assert_eq!(slots, vec![("main/aborted".to_owned(), second)]);
    assert_eq!(&head(p.path()), saved.id());
}

/// A merge stopped on a conflict: `side` and `main` both change `f`.
fn stopped_merging(p: &Path) -> CommitId {
    git(p, &["switch", "-q", "-c", "side"]);
    std::fs::write(p.join("f"), "side").unwrap();
    git(p, &["commit", "-qam", "side"]);
    let side = head(p);
    git(p, &["switch", "-q", "main"]);
    std::fs::write(p.join("f"), "main").unwrap();
    git(p, &["commit", "-qam", "main"]);
    side
}

fn merge_conflicting(p: &Path) {
    let out = git_command()
        .args(["merge", "side"])
        .current_dir(p)
        .output()
        .unwrap();
    assert!(!out.status.success(), "the merge was meant to conflict");
}

#[test]
fn a_merge_the_op_stopped_in_is_canceled() {
    let p = repo();
    let side = stopped_merging(p.path());
    let saved = GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    merge_conflicting(p.path());
    let steps = [OwnStep::Merge { source: side }];
    planned_then_run(
        p.path(),
        &Attribution {
            integrates: Integrates::Yes,
            own_steps: &steps,
        },
        "Canceled(Untouched)",
    );
    assert_eq!(GitVcs.mid_op(p.path()), None);
    assert_eq!(&head(p.path()), saved.id());
}

#[test]
fn a_merge_the_op_never_started_on_a_tip_it_never_wrote_is_canceled_and_its_tip_kept() {
    let p = repo();
    let saved = GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    stopped_merging(p.path());
    let at = head(p.path());
    merge_conflicting(p.path());
    let outcome = planned_then_run(p.path(), &Attribution::default(), "Canceled(Restored)");
    assert_eq!(GitVcs.mid_op(p.path()), None);
    assert_eq!(&head(p.path()), saved.id());
    let kept = crate::views::Views::new()
        .listed_backups(&GitVcs, p.path(), RemoteTracking::Counted)
        .unwrap();
    assert!(kept.iter().any(|b| b.backup.tip.id() == &at), "{outcome:?}");
}

#[test]
fn a_checkout_switched_off_its_branch_is_switched_back() {
    let p = repo();
    GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    git(p.path(), &["switch", "-q", "-c", "other"]);
    planned_then_run(p.path(), &Attribution::default(), "SwitchedBack(Untouched)");
    assert_eq!(git(p.path(), &["branch", "--show-current"]), "main");
}

#[test]
fn a_detached_checkout_is_put_back_on_its_branch() {
    let p = repo();
    GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    git(p.path(), &["switch", "-q", "--detach"]);
    planned_then_run(p.path(), &Attribution::default(), "SwitchedBack(Untouched)");
    assert_eq!(git(p.path(), &["branch", "--show-current"]), "main");
}

#[test]
fn edits_are_kept_before_the_reset() {
    let p = repo();
    let saved = GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    commit(p.path(), "op");
    std::fs::write(p.path().join("f"), "edited").unwrap();
    let outcome = planned_then_run(p.path(), &Attribution::default(), "Restored");
    assert!(
        matches!(outcome, VerifiedRestoreOutcome::Kept { .. }),
        "{outcome:?}"
    );
    assert_eq!(&head(p.path()), saved.id());
}

#[test]
fn a_submodule_left_dirty_elsewhere_does_not_block_the_reset_that_never_touches_it() {
    let sub = repo();
    let p = repo();
    git(
        p.path(),
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            sub.path().to_str().unwrap(),
            "sub",
        ],
    );
    git(p.path(), &["commit", "-qm", "sub"]);
    GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    commit(p.path(), "op");
    std::fs::write(p.path().join("sub/f"), "dirt in the submodule").unwrap();
    planned_then_run(p.path(), &Attribution::default(), "Restored");
    assert_eq!(
        std::fs::read_to_string(p.path().join("sub/f")).unwrap(),
        "dirt in the submodule"
    );
}

#[test]
fn a_branch_held_elsewhere_blocks_the_switch_back() {
    let p = repo();
    GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    git(p.path(), &["switch", "-q", "-c", "other"]);
    let wt = crate::tempdir().unwrap();
    let wt = wt.path().join("wt");
    git(
        p.path(),
        &["worktree", "add", "-q", wt.to_str().unwrap(), "main"],
    );
    planned_then_run(p.path(), &Attribution::default(), "CannotSwitchBack");
    assert_eq!(git(p.path(), &["branch", "--show-current"]), "other");
}

#[test]
fn a_branch_gone_blocks_the_switch_back() {
    let p = repo();
    git(p.path(), &["switch", "-q", "-c", "topic"]);
    GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    git(p.path(), &["switch", "-q", "main"]);
    git(p.path(), &["branch", "-q", "-d", "topic"]);
    planned_then_run(p.path(), &Attribution::default(), "CannotSwitchBack");
    assert_eq!(git(p.path(), &["branch", "--show-current"]), "main");
}

#[test]
fn a_plan_the_checkout_moved_under_writes_nothing_and_reports_what_it_holds() {
    let p = repo();
    GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    commit(p.path(), "op");
    let plan = GitVcs
        .plan_checkout_restore(p.path(), &key(), &Attribution::default())
        .unwrap();
    let seen = super::handle::open(p.path()).unwrap().view().unwrap();
    let moved = commit(p.path(), "meanwhile");

    let outcome = super::restore::restore_one(p.path(), &key(), &plan, &seen).unwrap();

    let VerifiedRestoreOutcome::ForeignTip { observed_tip, .. } = outcome else {
        panic!("expected the moved checkout reported, got {outcome:?}");
    };
    assert_eq!(observed_tip, moved);
    assert_eq!(head(p.path()), moved);
    assert!(GitVcs::store_view(p.path())
        .ok()
        .and_then(|view| view.saved_tip(&key()))
        .is_some());
}

#[test]
fn a_ref_plan_the_branch_moved_under_writes_nothing() {
    let p = repo();
    let at = head(p.path());
    git(p.path(), &["branch", "topic"]);
    git(p.path(), &["switch", "-q", "-c", "work"]);
    let wrote = commit(p.path(), "op");
    git(p.path(), &["branch", "-qf", "topic", wrote.as_str()]);
    let saved = RefSavepoint {
        branch: RawRefName::new("topic"),
        at,
    };
    let plan = GitVcs.plan_ref_restore(p.path(), &saved, &[]).unwrap();
    assert!(matches!(plan, RefRestorePlan::Restore { .. }), "{plan:?}");
    let moved = commit(p.path(), "meanwhile");
    git(p.path(), &["branch", "-qf", "topic", moved.as_str()]);

    let outcome = GitVcs
        .execute_ref_restore(p.path(), &key(), &saved, &plan)
        .unwrap();

    assert!(
        matches!(&outcome, crate::vcs::RefRestoreOutcome::Foreign { observed: Some(o), .. } if *o == moved),
        "{outcome:?}"
    );
    assert_eq!(git(p.path(), &["rev-parse", "topic"]), moved.as_str());
}

fn switch_refused(p: &Path, to: &str) -> bool {
    let refused = !git_command()
        .args(["switch", "-q", "--detach", to])
        .current_dir(p)
        .status()
        .unwrap()
        .success();
    if !refused {
        git(p, &["switch", "-q", "-"]);
    }
    refused
}

fn agrees_with_git(p: &Path, to: &CommitId) {
    let predicted = GitVcs::edits_block_switch(p, to).unwrap().is_some();
    assert_eq!(predicted, switch_refused(p, to.as_str()));
}

#[test]
fn an_unresolved_index_blocks_a_switch_as_git_does() {
    let tmp = repo();
    let p = tmp.path();
    git(p, &["switch", "-qc", "side"]);
    std::fs::write(p.join("f"), "side").unwrap();
    git(p, &["commit", "-qam", "side"]);
    git(p, &["switch", "-q", "main"]);
    std::fs::write(p.join("f"), "main").unwrap();
    git(p, &["commit", "-qam", "main"]);
    let main = head(p);
    git(p, &["switch", "-q", "side"]);
    let _ = git_command()
        .args(["rebase", "main"])
        .current_dir(p)
        .output()
        .unwrap();
    git(p, &["rebase", "--quit"]);
    assert_eq!(
        GitVcs::edits_block_switch(p, &main).unwrap(),
        Some(InTheWay::Unresolved)
    );
    agrees_with_git(p, &main);
}

#[test]
fn a_renamed_file_with_edits_blocks_a_switch_as_git_does() {
    let tmp = repo();
    let p = tmp.path();
    std::fs::write(p.join("f"), "one\ntwo\nthree\nfour\nfive\n").unwrap();
    git(p, &["commit", "-qam", "f long"]);
    let base = head(p);
    git(p, &["mv", "f", "g"]);
    git(p, &["commit", "-qm", "f renamed g"]);
    std::fs::write(p.join("g"), "one\ntwo\nthree\nfour\nfive\nsix\n").unwrap();
    assert_eq!(
        GitVcs::edits_block_switch(p, &base).unwrap(),
        Some(InTheWay::Edits)
    );
    agrees_with_git(p, &base);
}

#[test]
fn an_ignored_file_a_switch_would_overwrite_blocks_it() {
    let tmp = repo();
    let p = tmp.path();
    let base = head(p);
    let to = commit(p, "u");
    git(p, &["switch", "-q", "--detach", base.as_str()]);
    std::fs::write(p.join(".git/info/exclude"), "u\n").unwrap();
    std::fs::write(p.join("u"), "mine").unwrap();
    assert_eq!(
        GitVcs::edits_block_switch(p, &to).unwrap(),
        Some(InTheWay::Ignored)
    );
}

fn set_aside_as_hinted(p: &Path, in_the_way: InTheWay) {
    let including = match in_the_way {
        InTheWay::Edits => crate::vcs::Including::Untracked,
        InTheWay::Ignored => crate::vcs::Including::Ignored,
        InTheWay::Unresolved => panic!("no stash sets aside an unresolved index"),
    };
    let line = crate::vcs::spelled(&GitVcs, crate::vcs::Action::SetAsideEdits(including))
        .replace("<checkout>", &p.display().to_string());
    let words: Vec<&str> = line.split_whitespace().skip(1).collect();
    git(p, &words);
}

#[test]
fn the_stash_each_obstacle_prints_clears_it() {
    let tmp = repo();
    let p = tmp.path();
    let base = head(p);
    let to = commit(p, "u");
    git(p, &["switch", "-q", "-c", "other", base.as_str()]);
    std::fs::write(p.join("u"), "untracked").unwrap();
    let in_the_way = GitVcs::edits_block_switch(p, &to).unwrap().unwrap();
    set_aside_as_hinted(p, in_the_way);
    assert_eq!(GitVcs::edits_block_switch(p, &to).unwrap(), None);
    std::fs::write(p.join(".git/info/exclude"), "u\n").unwrap();
    std::fs::write(p.join("u"), "ignored").unwrap();
    let in_the_way = GitVcs::edits_block_switch(p, &to).unwrap().unwrap();
    set_aside_as_hinted(p, in_the_way);
    assert_eq!(GitVcs::edits_block_switch(p, &to).unwrap(), None);
    assert_eq!(
        GitVcs::hard_move_discards(p, &ResolvedRevisionId::from(to.clone())).unwrap(),
        None
    );
}

#[test]
fn a_switch_back_here_keeps_the_ignored_file_it_overwrites() {
    let tmp = repo();
    let p = tmp.path();
    let base = head(p);
    commit(p, "u");
    GitVcs::file_checkout_savepoint(p, &key()).unwrap();
    git(p, &["switch", "-q", "-c", "other", base.as_str()]);
    std::fs::write(p.join(".git/info/exclude"), "u\n").unwrap();
    std::fs::write(p.join("u"), "mine").unwrap();
    let attribution = Attribution {
        ..Attribution::default()
    };
    let plan = GitVcs
        .plan_checkout_restore(p, &key(), &attribution)
        .unwrap();
    let seen = super::handle::open(p).unwrap().view().unwrap();
    let outcome = super::restore::restore_one(p, &key(), &plan, &seen).unwrap();
    assert_eq!(git(p, &["branch", "--show-current"]), "main", "{outcome:?}");
    assert!(
        !git(
            p,
            &[
                "log",
                "--all",
                "--diff-merges=first-parent",
                "--format=%H",
                "-Smine"
            ]
        )
        .is_empty(),
        "the ignored file's content is kept as a restore point: {outcome:?}"
    );
}

#[test]
fn a_held_index_lock_is_named_by_the_plan_not_read_as_edits() {
    let tmp = repo();
    let p = tmp.path();
    let base = head(p);
    let to = commit(p, "u");
    git(p, &["switch", "-q", "-c", "other", base.as_str()]);
    std::fs::write(p.join(".git/index.lock"), "").unwrap();
    let err = GitVcs::edits_block_switch(p, &to).unwrap_err();
    assert!(format!("{err:#}").contains("index.lock"), "{err:#}");
}

fn savepoint_survives(p: &Path) -> bool {
    GitVcs::store_view(p)
        .ok()
        .and_then(|view| view.saved_tip(&key()))
        .is_some()
}

#[test]
fn a_leave_stopped_plan_whose_merge_was_given_up_leaves_nothing_to_report() {
    let p = repo();
    let side = stopped_merging(p.path());
    merge_conflicting(p.path());
    let plan = GitVcs
        .plan_checkout_restore(p.path(), &key(), &Attribution::default())
        .unwrap();
    let seen = super::handle::open(p.path()).unwrap().view().unwrap();
    assert_eq!(named(&plan), "LeftStopped");
    git(p.path(), &["merge", "--abort"]);
    let outcome = super::restore::restore_one(p.path(), &key(), &plan, &seen).unwrap();
    assert_eq!(shape(&outcome), "NoSavepoint", "{outcome:?}");
    assert_eq!(GitVcs.mid_op(p.path()), None);
    assert_ne!(head(p.path()), side);
}

#[test]
fn an_untouched_plan_the_checkout_moved_under_keeps_its_savepoint() {
    let p = repo();
    GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    let plan = GitVcs
        .plan_checkout_restore(p.path(), &key(), &Attribution::default())
        .unwrap();
    let seen = super::handle::open(p.path()).unwrap().view().unwrap();
    assert_eq!(named(&plan), "Untouched");
    let moved = commit(p.path(), "meanwhile");
    let outcome = super::restore::restore_one(p.path(), &key(), &plan, &seen).unwrap();
    assert_eq!(shape(&outcome), "ForeignTip", "{outcome:?}");
    assert_eq!(head(p.path()), moved);
    assert!(savepoint_survives(p.path()));
}

#[test]
fn a_cancel_plan_whose_merge_was_given_up_cancels_nothing_and_keeps_its_savepoint() {
    let p = repo();
    let side = stopped_merging(p.path());
    GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    merge_conflicting(p.path());
    let steps = [OwnStep::Merge { source: side }];
    let attribution = Attribution {
        integrates: Integrates::Yes,
        own_steps: &steps,
    };
    let plan = GitVcs
        .plan_checkout_restore(p.path(), &key(), &attribution)
        .unwrap();
    let seen = super::handle::open(p.path()).unwrap().view().unwrap();
    assert_eq!(named(&plan), "Canceled(Untouched)");
    git(p.path(), &["merge", "--abort"]);
    let outcome = super::restore::restore_one(p.path(), &key(), &plan, &seen).unwrap();
    assert_eq!(shape(&outcome), "ForeignTip", "{outcome:?}");
    assert!(savepoint_survives(p.path()));
}

#[test]
fn a_switch_back_plan_the_checkout_moved_under_switches_nothing() {
    let p = repo();
    GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    git(p.path(), &["switch", "-q", "-c", "other"]);
    let plan = GitVcs
        .plan_checkout_restore(p.path(), &key(), &Attribution::default())
        .unwrap();
    let seen = super::handle::open(p.path()).unwrap().view().unwrap();
    assert_eq!(named(&plan), "SwitchedBack(Untouched)");
    git(p.path(), &["switch", "-q", "-c", "third"]);
    let outcome = super::restore::restore_one(p.path(), &key(), &plan, &seen).unwrap();
    assert_eq!(shape(&outcome), "ForeignTip", "{outcome:?}");
    assert_eq!(git(p.path(), &["branch", "--show-current"]), "third");
    assert!(savepoint_survives(p.path()));
}

fn ref_at_a_tip_the_op_wrote(p: &Path) -> (RefSavepoint, CommitId) {
    let at = head(p);
    git(p, &["branch", "topic"]);
    git(p, &["switch", "-q", "-c", "work"]);
    let saved = RefSavepoint {
        branch: RawRefName::new("topic"),
        at,
    };
    handle::open_store(p)
        .unwrap()
        .file_savepoints(
            &key(),
            &[crate::vcs::SavepointFiling::Branch {
                name: saved.branch.clone(),
                tip: saved.at.clone(),
            }],
        )
        .unwrap();
    let wrote = commit(p, "op");
    git(p, &["branch", "-qf", "topic", wrote.as_str()]);
    (saved, wrote)
}

/// Restoring a branch as a ref keeps its tip in the branch's slot before the
/// reset where the tip holds a commit no other branch reaches, whatever the
/// op's record says that tip is.
#[test]
fn a_ref_restore_keeps_a_tip_nothing_else_reaches_in_the_branchs_slot() {
    let p = repo();
    let (saved, wrote) = ref_at_a_tip_the_op_wrote(p.path());
    git(p.path(), &["switch", "-q", "main"]);
    git(p.path(), &["branch", "-qD", "work"]);
    let plan = GitVcs.plan_ref_restore(p.path(), &saved, &[]).unwrap();

    let outcome = GitVcs
        .execute_ref_restore(p.path(), &key(), &saved, &plan)
        .unwrap();

    let crate::vcs::RefRestoreOutcome::Kept { tip, backup } = &outcome else {
        panic!("expected the tip kept, got {outcome:?}");
    };
    assert_eq!(*tip, wrote);
    assert_eq!(backup.backup().name.as_str(), "topic/aborted");
    let listed = crate::views::Views::new()
        .listed_backups(&GitVcs, p.path(), crate::vcs::RemoteTracking::Ignored)
        .unwrap();
    let slot = listed
        .iter()
        .find(|l| l.backup.name.as_str() == "topic/aborted")
        .expect("the slot is listed");
    assert_eq!(slot.backup.tip.id(), &wrote);
    assert_eq!(git(p.path(), &["rev-parse", "topic"]), saved.at.as_str());
    let stood_at = handle::open_store(p.path())
        .unwrap()
        .stood_at(&saved.branch)
        .unwrap();
    assert!(!stood_at.contains(&wrote), "the log says it was taken back");
    assert!(stood_at.contains(&saved.at), "{stood_at:?}");
}

/// A tip another branch reaches is reset with nothing kept.
#[test]
fn a_ref_restore_keeps_nothing_of_a_tip_another_branch_reaches() {
    let p = repo();
    let (saved, _) = ref_at_a_tip_the_op_wrote(p.path());
    let plan = GitVcs.plan_ref_restore(p.path(), &saved, &[]).unwrap();

    let outcome = GitVcs
        .execute_ref_restore(p.path(), &key(), &saved, &plan)
        .unwrap();

    assert_eq!(outcome, crate::vcs::RefRestoreOutcome::Restored);
    assert_eq!(git(p.path(), &["rev-parse", "topic"]), saved.at.as_str());
    assert!(crate::views::Views::new()
        .listed_backups(&GitVcs, p.path(), crate::vcs::RemoteTracking::Ignored)
        .unwrap()
        .is_empty());
}

#[test]
fn a_ref_untouched_plan_the_branch_moved_under_keeps_its_savepoint() {
    let p = repo();
    let at = head(p.path());
    git(p.path(), &["branch", "topic"]);
    let saved = RefSavepoint {
        branch: RawRefName::new("topic"),
        at,
    };
    handle::open_store(p.path())
        .unwrap()
        .file_savepoints(
            &key(),
            &[crate::vcs::SavepointFiling::Branch {
                name: saved.branch.clone(),
                tip: saved.at.clone(),
            }],
        )
        .unwrap();
    let plan = GitVcs.plan_ref_restore(p.path(), &saved, &[]).unwrap();
    assert!(matches!(plan, RefRestorePlan::Untouched), "{plan:?}");
    git(p.path(), &["switch", "-q", "topic"]);
    let moved = commit(p.path(), "meanwhile");
    git(p.path(), &["switch", "-q", "main"]);

    let outcome = GitVcs
        .execute_ref_restore(p.path(), &key(), &saved, &plan)
        .unwrap();

    assert!(
        matches!(&outcome, crate::vcs::RefRestoreOutcome::Foreign { observed: Some(o), .. } if *o == moved),
        "{outcome:?}"
    );
    assert_eq!(git(p.path(), &["rev-parse", "topic"]), moved.as_str());
    assert_eq!(
        GitVcs::store_view(p.path())
            .map(|view| view.ref_savepoints(&key()))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn a_ref_restore_plan_the_branch_was_checked_out_under_writes_nothing() {
    let p = repo();
    let (saved, wrote) = ref_at_a_tip_the_op_wrote(p.path());
    let plan = GitVcs.plan_ref_restore(p.path(), &saved, &[]).unwrap();
    assert!(matches!(plan, RefRestorePlan::Restore { .. }), "{plan:?}");
    git(p.path(), &["switch", "-q", "topic"]);

    let outcome = GitVcs
        .execute_ref_restore(p.path(), &key(), &saved, &plan)
        .unwrap();

    assert!(
        matches!(&outcome, crate::vcs::RefRestoreOutcome::Foreign { why, .. } if why.contains("checked out")),
        "{outcome:?}"
    );
    assert_eq!(git(p.path(), &["rev-parse", "topic"]), wrote.as_str());
    assert_eq!(
        GitVcs::store_view(p.path())
            .map(|view| view.ref_savepoints(&key()))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn a_branch_held_by_a_checkout_the_plan_switches_off_does_not_block_its_restore() {
    let p = repo();
    let (saved, _) = ref_at_a_tip_the_op_wrote(p.path());
    git(p.path(), &["switch", "-q", "topic"]);
    let held = vec![p.path().to_path_buf()];
    let blocked = GitVcs.plan_ref_restore(p.path(), &saved, &[]).unwrap();
    assert!(
        matches!(blocked, RefRestorePlan::Blocked { .. }),
        "{blocked:?}"
    );
    let freed = GitVcs.plan_ref_restore(p.path(), &saved, &held).unwrap();
    assert!(matches!(freed, RefRestorePlan::Restore { .. }), "{freed:?}");
}

#[test]
fn edits_that_collide_with_the_switch_back_are_kept_and_it_runs() {
    let p = repo();
    let base = head(p.path());
    std::fs::write(p.path().join("f"), "2").unwrap();
    git(p.path(), &["commit", "-qam", "op"]);
    GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    git(p.path(), &["switch", "-q", "-c", "other", base.as_str()]);
    std::fs::write(p.path().join("f"), "mine").unwrap();
    let plan = GitVcs
        .plan_checkout_restore(p.path(), &key(), &Attribution::default())
        .unwrap();
    let seen = super::handle::open(p.path()).unwrap().view().unwrap();
    let outcome = super::restore::restore_one(p.path(), &key(), &plan, &seen).unwrap();
    assert_eq!(git(p.path(), &["branch", "--show-current"]), "main");
    assert!(
        !git(
            p.path(),
            &[
                "log",
                "--all",
                "--diff-merges=first-parent",
                "--format=%H",
                "-Smine"
            ]
        )
        .is_empty(),
        "the edit is kept as a restore point: {outcome:?}"
    );
}

#[test]
fn a_switch_back_from_a_detached_head_keeps_its_commits() {
    let p = repo();
    GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    git(p.path(), &["switch", "-q", "--detach"]);
    let stranded = commit(p.path(), "stranded");
    let plan = GitVcs
        .plan_checkout_restore(p.path(), &key(), &Attribution::default())
        .unwrap();
    let seen = super::handle::open(p.path()).unwrap().view().unwrap();
    let outcome = super::restore::restore_one(p.path(), &key(), &plan, &seen).unwrap();
    assert_eq!(git(p.path(), &["branch", "--show-current"]), "main");
    let reached = git(
        p.path(),
        &[
            "for-each-ref",
            "--contains",
            stranded.as_str(),
            "--format=%(refname)",
        ],
    );
    assert!(
        !reached.is_empty(),
        "the commit stays on a ref: {outcome:?}"
    );
}

#[test]
fn an_untracked_file_in_a_cancels_way_is_kept_before_it_is_cleared() {
    let p = repo();
    git(p.path(), &["switch", "-q", "-c", "topic"]);
    std::fs::write(p.path().join("f"), "topic").unwrap();
    git(p.path(), &["commit", "-qam", "topic"]);
    commit(p.path(), "g");
    GitVcs::file_checkout_savepoint(p.path(), &key()).unwrap();
    git(p.path(), &["switch", "-q", "main"]);
    std::fs::write(p.path().join("f"), "main").unwrap();
    git(p.path(), &["commit", "-qam", "main"]);
    git(p.path(), &["switch", "-q", "topic"]);
    let rebase = git_command()
        .args(["rebase", "main"])
        .current_dir(p.path())
        .output()
        .unwrap();
    assert!(!rebase.status.success(), "the rebase was meant to stop");
    std::fs::write(p.path().join("g"), "mine").unwrap();
    std::fs::write(p.path().join("f"), "resolving").unwrap();

    let plan = GitVcs
        .plan_checkout_restore(
            p.path(),
            &key(),
            &Attribution {
                ..Attribution::default()
            },
        )
        .unwrap();
    let seen = super::handle::open(p.path()).unwrap().view().unwrap();
    assert!(
        matches!(&plan, CheckoutRestorePlan::Cancel { clear_first: Some(paths), .. }
            if paths.iter().any(|path| path == "g")),
        "{plan:?}"
    );
    let outcome = super::restore::restore_one(p.path(), &key(), &plan, &seen).unwrap();

    assert_eq!(GitVcs.mid_op(p.path()), None, "{outcome:?}");
    let VerifiedRestoreOutcome::Kept { kept, .. } = &outcome else {
        panic!("expected the working copy kept, got {outcome:?}");
    };
    let Some(edits) = kept
        .iter()
        .find(|k| k.backup().mark == Some(RestorePointMark::AbortedWorkingCopy))
    else {
        panic!("expected the working copy kept, got {outcome:?}");
    };
    let tip = edits.backup().tip.id().as_str().to_owned();
    assert_eq!(git(p.path(), &["show", &format!("{tip}:g")]), "mine");
    assert_eq!(git(p.path(), &["show", &format!("{tip}:f")]), "resolving");
}

fn files(at: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut files = std::collections::BTreeMap::new();
    let mut folders = vec![at.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.ends_with(".git") {
                continue;
            }
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let named = crate::path_spelling::weave_relative(path.strip_prefix(at).unwrap());
            files.insert(named, std::fs::read(&path).unwrap());
        }
    }
    files
}

fn put(p: &Path, name: &str, text: &str) {
    let path = p.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A starting state, and an operation's commit over it that changes, adds and takes
/// away files.
fn moved(p: &Path) {
    for name in ["changed", "edited", "gone", "folder/gone", "same"] {
        put(p, name, "before");
    }
    git(p, &["add", "."]);
    git(p, &["commit", "-qm", "before"]);
    GitVcs::file_checkout_savepoint(p, &key()).unwrap();
    git(p, &["rm", "-q", "gone", "folder/gone"]);
    put(p, "changed", "after");
    commit(p, "added");
    put(p, "untouched", "a person's");
}

/// Two sides that conflict, and a file git is told not to look at.
fn hidden(p: &Path) {
    put(p, "hidden", "before");
    commit(p, "hidden");
    stopped_merging(p);
    git(p, &["update-index", "--assume-unchanged", "hidden"]);
}

fn rebase_conflicting(p: &Path) {
    let mut rebase = git_command();
    let rebase = rebase.args(["rebase", "side"]).current_dir(p).output();
    assert!(!rebase.unwrap().status.success());
}

type State = (
    &'static str,
    fn(&Path),
    &'static str,
    &'static [&'static str],
);

/// Each state with how abort ends there, and what its list names that the abort
/// leaves as it is.
const STATES: [State; 10] = [
    ("moved", moved, "Restored", &[]),
    (
        "moved, with edits and files in the way",
        |p| {
            moved(p);
            put(p, "edited", "a person's");
            put(p, "gone", "a person's");
            put(p, "folder/gone/theirs", "a person's");
            put(p, "folder/beside", "a person's");
            std::fs::rename(p.join("changed"), p.join(".git/changed")).unwrap();
            git(p, &["rm", "-q", "--cached", "same"]);
        },
        "Restored",
        &["same"],
    ),
    (
        "stopped in a merge",
        |p| {
            let side = stopped_merging(p);
            GitVcs::file_checkout_savepoint(p, &key()).unwrap();
            put(p, "untouched", "a person's");
            assert_ne!(side, head(p));
            merge_conflicting(p);
        },
        "Canceled(Untouched)",
        &[],
    ),
    (
        "stopped in a merge that the way back goes through",
        |p| {
            moved(p);
            stopped_merging(p);
            merge_conflicting(p);
        },
        "Canceled(Restored)",
        &[],
    ),
    (
        "stopped in a rebase",
        |p| {
            stopped_merging(p);
            put(p, "later", "later");
            commit(p, "later");
            GitVcs::file_checkout_savepoint(p, &key()).unwrap();
            rebase_conflicting(p);
            assert!(!p.join("later").exists());
        },
        "Canceled(Untouched)",
        &[],
    ),
    (
        "switched to another branch",
        |p| {
            put(p, "main", "main");
            commit(p, "main");
            GitVcs::file_checkout_savepoint(p, &key()).unwrap();
            git(p, &["switch", "-q", "-c", "other", "HEAD~1"]);
            put(p, "f", "other");
            commit(p, "other");
        },
        "SwitchedBack(Untouched)",
        &[],
    ),
    (
        "stopped in a merge, with a file hidden from git",
        |p| {
            hidden(p);
            GitVcs::file_checkout_savepoint(p, &key()).unwrap();
            merge_conflicting(p);
            put(p, "hidden", "a person's");
        },
        "Canceled(Untouched)",
        &["hidden"],
    ),
    (
        "stopped in a rebase, with a file hidden from git",
        |p| {
            hidden(p);
            GitVcs::file_checkout_savepoint(p, &key()).unwrap();
            rebase_conflicting(p);
            put(p, "hidden", "a person's");
        },
        "Canceled(Untouched)",
        &[],
    ),
    (
        "moved, with a clone staged",
        |p| {
            moved(p);
            put(p, "nest/z", "a person's");
            git(&p.join("nest"), &["init", "-q"]);
            commit(&p.join("nest"), "mine");
            git(p, &["add", "-A"]);
        },
        "Restored",
        &[],
    ),
    (
        "killed once some files were back",
        |p| {
            moved(p);
            put(p, "changed", "before");
            put(p, "gone", "before");
            git(p, &["add", "changed", "gone"]);
        },
        "Restored",
        &["changed", "gone"],
    ),
];

#[test]
fn every_file_an_abort_changes_is_on_the_list_it_looks_for_repositories_by() {
    for (state, make, ends, beyond) in STATES {
        let tmp = repo();
        let p = tmp.path();
        make(p);
        let integrates = Attribution {
            integrates: Integrates::Yes,
            own_steps: &[],
        };
        let plan = GitVcs
            .plan_checkout_restore(p, &key(), &integrates)
            .unwrap();
        let goes = super::restore::goes_through(&plan);
        let listed = super::restore::written_by_abort(p, &goes).unwrap();
        let before = files(p);

        planned_then_run(p, &integrates, ends);

        let after = files(p);
        let paths: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
        let changed = paths
            .into_iter()
            .filter(|p| before.get(*p) != after.get(*p));
        let changed: Vec<&String> = changed.collect();
        assert!(!changed.is_empty(), "{state}");
        let holds = |listed: &str, path: &str| {
            let below = path.strip_prefix(listed);
            below.is_some_and(|below| below.is_empty() || below.starts_with('/'))
        };
        for path in &changed {
            let is_listed = listed.iter().any(|listed| holds(listed, path));
            assert!(is_listed, "{state}: {path} is not in {listed:?}");
        }
        let untouched = listed
            .iter()
            .filter(|listed| !changed.iter().any(|path| holds(listed, path)));
        assert_eq!(
            untouched.collect::<Vec<_>>(),
            beyond,
            "{state}: {changed:?}"
        );
    }
}

/// Holds with any git; one older than 2.50 takes a name that exists as it is.
#[test]
fn abort_reads_no_file_name_as_a_pattern() {
    let tmp = repo();
    let p = tmp.path();
    put(p, "a.txt", "before");
    put(p, "b.txt", "before");
    put(p, "[b].txt", "before");
    commit(p, "tracked");
    moved(p);
    put(p, "[ab].txt", "a person's");
    git(p, &["add", "[[]ab].txt"]);
    git(p, &["update-index", "--assume-unchanged", "b.txt"]);
    put(p, "b.txt", "an edit git is told not to look at");
    put(p, "[b].txt", "an edit");
    let integrates = Attribution {
        integrates: Integrates::Yes,
        own_steps: &[],
    };

    planned_then_run(p, &integrates, "Restored");

    let after = files(p);
    let holds = |path: &str| after.get(path).map(|text| String::from_utf8_lossy(text));
    assert_eq!(holds("[ab].txt"), None);
    assert_eq!(holds("a.txt").as_deref(), Some("before"));
    assert_eq!(holds("[b].txt").as_deref(), Some("before"));
    let edit = "an edit git is told not to look at";
    assert_eq!(holds("b.txt").as_deref(), Some(edit));
}

#[test]
fn only_a_submodule_that_a_commit_on_the_way_records_at_that_path_is_in_nobodys_way() {
    let sub = repo();
    let tmp = repo();
    let p = tmp.path();
    let sub = sub.path().to_str().unwrap();
    let add = [
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        sub,
        "sub",
    ];
    git(p, &add);
    git(p, &["commit", "-qm", "a submodule"]);
    let with_it = head(p);
    let in_the_way = |commits: &[&CommitId]| {
        let written = BTreeSet::from(["sub".to_owned()]);
        let found = super::nested::repository_in_the_way(p, &written, commits).unwrap();
        found.map(|repository| repository.at)
    };
    assert_eq!(in_the_way(&[&with_it]), None);
    assert_eq!(in_the_way(&[]), Some(p.join("sub")));

    git(p, &["rm", "-q", "--cached", "sub"]);
    git(p, &["commit", "-qm", "drops it, and its folder stands"]);
    assert_eq!(in_the_way(&[&head(p)]), Some(p.join("sub")));
}

/// A stop of `verb` on the commit `side`, which has a submodule where `main` has
/// the file `both`.
fn stopped_over_a_submodule(p: &Path, sub: &Path, verb: &str) {
    commit(p, "both");
    git(p, &["switch", "-q", "-c", "side"]);
    git(p, &["rm", "-q", "both"]);
    let file = "protocol.file.allow=always";
    let add = [
        "-c",
        file,
        "submodule",
        "add",
        "-q",
        sub.to_str().unwrap(),
        "both",
    ];
    git(p, &add);
    put(p, "f", "side");
    git(p, &["commit", "-qam", "side"]);
    std::fs::rename(p.join("both"), p.join(".git/elsewhere")).unwrap();
    git(p, &["switch", "-q", "main"]);
    put(p, "f", "main");
    git(p, &["commit", "-qam", "main"]);
    GitVcs::file_checkout_savepoint(p, &key()).unwrap();
    let stopped = git_command().args([verb, "side"]).current_dir(p).output();
    assert!(!stopped.unwrap().status.success());
    git(p, &["-c", file, "submodule", "update", "--init", "-q"]);
    assert!(p.join("both/.git").exists());
}

#[test]
fn a_submodule_that_the_side_taken_in_records_is_in_nobodys_way() {
    for verb in ["merge", "cherry-pick"] {
        let (sub, tmp) = (repo(), repo());
        let p = tmp.path();
        stopped_over_a_submodule(p, sub.path(), verb);
        let integrates = Attribution {
            integrates: Integrates::Yes,
            own_steps: &[],
        };
        let plan = GitVcs
            .plan_checkout_restore(p, &key(), &integrates)
            .unwrap();
        let goes = super::restore::goes_through(&plan);
        let in_the_way = super::restore::in_aborts_way(p, &goes).unwrap();
        assert_eq!(in_the_way.map(|found| found.at), None, "{verb}");
        planned_then_run(p, &integrates, "Canceled(Untouched)");
        assert_eq!(std::fs::read_to_string(p.join("both")).unwrap(), "both");
    }
}
