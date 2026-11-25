use super::super::bracket::{Bracket, Intent, Marker, Standpoint};
use super::super::{git_command_in_test, GitVcs};
use crate::vcs::{
    BringTo, BusyBy, CheckoutView, CommitId, CommitWhat, EditsOutcome, EditsPolicy, HeldWhy, On,
    Operation, RecoverHow, Recovered, Standing, Vcs, VcsError, Why,
};
use std::path::{Path, PathBuf};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_command_in_test()
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn id(dir: &Path, rev: &str) -> CommitId {
    CommitId::parse(&git(dir, &["rev-parse", rev])).unwrap()
}

/// A store whose `main` holds `a.txt` and `b.txt`, and a linked checkout of
/// it on `feat`, which `main` then moves past from the store's home: the
/// linked checkout is left `Behind` at the first commit.
struct Fixture {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    linked: PathBuf,
    first: CommitId,
    second: CommitId,
}

fn fixture() -> Fixture {
    let tmp = crate::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir(&home).unwrap();
    git(&home, &["init", "-q", "--initial-branch=main"]);
    git(&home, &["config", "user.name", "t"]);
    git(&home, &["config", "user.email", "t@t"]);
    std::fs::write(home.join("a.txt"), "a1\n").unwrap();
    std::fs::write(home.join("b.txt"), "b1\n").unwrap();
    git(&home, &["add", "."]);
    git(&home, &["commit", "-q", "-m", "first"]);
    let first = id(&home, "HEAD");
    let linked = tmp.path().join("linked");
    git(
        &home,
        &[
            "worktree",
            "add",
            "-q",
            linked.to_str().unwrap(),
            "-b",
            "feat",
        ],
    );
    std::fs::write(home.join("a.txt"), "a2\n").unwrap();
    git(&home, &["commit", "-q", "-am", "second"]);
    let second = id(&home, "HEAD");
    Fixture {
        _tmp: tmp,
        home,
        linked,
        first,
        second,
    }
}

fn open(dir: &Path) -> crate::vcs::Checkout {
    GitVcs.open(dir).unwrap()
}

fn view(dir: &Path) -> CheckoutView {
    open(dir).view().unwrap()
}

fn behind(f: &Fixture) -> CheckoutView {
    git(
        &f.home,
        &["update-ref", "refs/heads/feat", f.second.as_str()],
    );
    let seen = view(&f.linked);
    assert_eq!(
        seen.standing,
        Standing::Behind {
            files_at: f.first.clone()
        }
    );
    seen
}

fn why(e: VcsError) -> Why {
    match e {
        VcsError::Refused { refusal, .. } => refusal.why,
        other => panic!("not a refusal: {other:#}"),
    }
}

#[test]
fn a_bring_up_writes_the_moved_residue_and_reads_current() {
    let f = fixture();
    let seen = behind(&f);
    let c = open(&f.linked);
    let plan = c
        .plan_bring(
            &seen,
            BringTo::BranchTip {
                edits: EditsPolicy::Refuse,
            },
        )
        .unwrap();
    assert_eq!(plan.writes, vec!["a.txt".to_owned()]);
    assert!(plan.held.is_empty());
    let brought = c.bring(plan, None).unwrap();
    assert_eq!(brought.view.standing, Standing::Current { recorded: true });
    assert!(brought.view.edits.is_empty(), "{:?}", brought.view.edits);
    assert_eq!(
        std::fs::read_to_string(f.linked.join("a.txt")).unwrap(),
        "a2\n"
    );
}

#[test]
fn a_bring_up_refuses_an_edit_on_a_path_it_moves_and_writes_nothing() {
    let f = fixture();
    std::fs::write(f.linked.join("a.txt"), "mine\n").unwrap();
    let seen = behind(&f);
    let c = open(&f.linked);
    let plan = c
        .plan_bring(
            &seen,
            BringTo::BranchTip {
                edits: EditsPolicy::Refuse,
            },
        )
        .unwrap();
    assert_eq!(plan.held.len(), 1);
    assert_eq!(plan.held[0].why, HeldWhy::EditedAndMoved);
    assert!(matches!(
        why(c.bring(plan, None).unwrap_err()),
        Why::EditsHeld(_)
    ));
    assert_eq!(
        std::fs::read_to_string(f.linked.join("a.txt")).unwrap(),
        "mine\n"
    );
    assert!(view(&f.linked).interrupted.is_none());
}

#[test]
fn a_bring_planned_before_the_branch_moved_again_refuses_moved() {
    let f = fixture();
    let seen = behind(&f);
    let c = open(&f.linked);
    let plan = c
        .plan_bring(
            &seen,
            BringTo::BranchTip {
                edits: EditsPolicy::Refuse,
            },
        )
        .unwrap();
    git(
        &f.home,
        &["update-ref", "refs/heads/feat", f.first.as_str()],
    );
    assert_eq!(why(c.bring(plan, None).unwrap_err()), Why::Moved);
}

#[test]
fn an_advance_moves_the_branch_and_its_files_forward() {
    let f = fixture();
    let seen = view(&f.linked);
    let c = open(&f.linked);
    let plan = c
        .plan_bring(
            &seen,
            BringTo::Advance {
                to: f.second.clone(),
            },
        )
        .unwrap();
    let brought = c.bring(plan, None).unwrap();
    assert_eq!(brought.view.on.commit(), Some(&f.second));
    assert_eq!(brought.view.standing, Standing::Current { recorded: true });
}

#[test]
fn an_advance_to_a_commit_that_does_not_descend_refuses_not_fast_forward() {
    let f = fixture();
    std::fs::write(f.linked.join("b.txt"), "b-feat\n").unwrap();
    git(&f.linked, &["commit", "-q", "-am", "feat"]);
    let c = open(&f.linked);
    let refused = c
        .plan_bring(
            &view(&f.linked),
            BringTo::Advance {
                to: f.second.clone(),
            },
        )
        .unwrap_err();
    assert_eq!(why(refused), Why::NotFastForward);
}

#[test]
fn a_detach_stands_on_the_commit_and_a_switch_back_attaches() {
    let f = fixture();
    let c = open(&f.linked);
    let plan = c
        .plan_bring(
            &view(&f.linked),
            BringTo::Detach {
                at: f.second.clone(),
                departure: crate::alignment::Departure::granted(),
            },
        )
        .unwrap();
    let brought = c.bring(plan, None).unwrap();
    assert_eq!(
        brought.view.on,
        On::Detached {
            at: f.second.clone()
        }
    );
    let back = crate::vcs::FoundBranch::named(f.home.clone(), "feat", f.first.clone().into());
    let plan = c
        .plan_bring(
            &brought.view,
            BringTo::Switch {
                branch: back,
                departure: crate::alignment::Departure::granted(),
            },
        )
        .unwrap();
    let brought = c.bring(plan, None).unwrap();
    assert_eq!(brought.view.on.branch().map(|b| b.as_str()), Some("feat"));
    assert_eq!(
        std::fs::read_to_string(f.linked.join("a.txt")).unwrap(),
        "a1\n"
    );
}

#[test]
fn a_switch_to_an_absent_branch_creates_it_at_its_start() {
    let f = fixture();
    let c = open(&f.linked);
    let new = crate::vcs::FoundBranch::named(f.home.clone(), "fresh", f.second.clone().into());
    let plan = c
        .plan_bring(
            &view(&f.linked),
            BringTo::Switch {
                branch: new,
                departure: crate::alignment::Departure::granted(),
            },
        )
        .unwrap();
    let brought = c.bring(plan, None).unwrap();
    assert_eq!(brought.view.on.branch().map(|b| b.as_str()), Some("fresh"));
    assert_eq!(brought.view.on.commit(), Some(&f.second));
}

#[test]
fn a_set_aside_keeps_the_edits_in_a_backup_and_brings_the_checkout_up() {
    let f = fixture();
    std::fs::write(f.linked.join("a.txt"), "mine\n").unwrap();
    std::fs::write(f.linked.join("b.txt"), "b-mine\n").unwrap();
    let seen = behind(&f);
    let c = open(&f.linked);
    let plan = c
        .plan_bring(
            &seen,
            BringTo::BranchTip {
                edits: EditsPolicy::SetAside,
            },
        )
        .unwrap();
    let brought = c
        .bring(plan, None)
        .unwrap_or_else(|e| panic!("{e:#}: {:?}", view(&f.linked).interrupted));
    let EditsOutcome::SetAside { backup } = &brought.edits else {
        panic!("{:?}", brought.edits);
    };
    assert!(backup.as_str().contains("set-aside-"), "{backup}");
    assert_eq!(brought.view.standing, Standing::Current { recorded: true });
    assert_eq!(
        std::fs::read_to_string(f.linked.join("a.txt")).unwrap(),
        "a2\n"
    );
    assert_eq!(
        std::fs::read_to_string(f.linked.join("b.txt")).unwrap(),
        "b-mine\n",
        "an edit on a path the bring does not write stays an edit"
    );
    let kept = git(
        &f.home,
        &[
            "show",
            &format!("refs/rwv/backup/{}:a.txt", backup.as_str()),
        ],
    );
    assert_eq!(kept, "mine");
    let private = PathBuf::from(git(&f.linked, &["rev-parse", "--absolute-git-dir"]));
    assert!(super::super::checkout_record::read(&private)
        .unwrap()
        .is_some());
}

#[test]
fn a_commit_of_paths_commits_their_next_commit_versions_and_leaves_no_marker() {
    let f = fixture();
    std::fs::write(f.linked.join("b.txt"), "b2\n").unwrap();
    git(&f.linked, &["add", "b.txt"]);
    std::fs::write(f.linked.join("b.txt"), "b3\n").unwrap();
    std::fs::write(f.linked.join("c.txt"), "c\n").unwrap();
    let c = open(&f.linked);
    let committed = c
        .commit(
            &view(&f.linked),
            CommitWhat::Paths(vec!["b.txt".to_owned()]),
            "b",
            &[],
            None,
        )
        .unwrap();
    assert_eq!(id(&f.linked, "HEAD^"), f.first);
    assert_eq!(git(&f.linked, &["show", "HEAD:b.txt"]), "b2");
    assert_eq!(committed.view.on.commit(), Some(&committed.id));
    assert!(committed.view.interrupted.is_none());
    assert!(committed.view.edits.iter().any(|e| e.path == "c.txt"));
}

#[test]
fn a_commit_planned_on_a_tip_that_moved_refuses_moved() {
    let f = fixture();
    let seen = view(&f.linked);
    std::fs::write(f.linked.join("b.txt"), "b2\n").unwrap();
    git(&f.linked, &["commit", "-q", "-am", "racing"]);
    std::fs::write(f.linked.join("b.txt"), "b3\n").unwrap();
    let refused = open(&f.linked)
        .commit(&seen, CommitWhat::AllEdits, "late", &[], None)
        .unwrap_err();
    assert_eq!(why(refused), Why::Moved);
}

fn private(dir: &Path) -> PathBuf {
    PathBuf::from(git(dir, &["rev-parse", "--absolute-git-dir"]))
}

#[test]
fn a_bring_up_cut_short_after_its_files_reads_interrupted_and_recover_finishes_it() {
    let f = fixture();
    let seen = behind(&f);
    let at = super::At {
        dir: &f.linked,
        private_dir: &private(&f.linked),
        common_dir: &f.home.join(".git"),
    };
    {
        let (mut bracket, _) =
            Bracket::open(&f.linked, at.private_dir, &seen, || at.view(), |_, _| true).unwrap();
        bracket
            .mark(Marker::new(
                Operation::BringUp,
                None,
                Standpoint::of(&seen),
                Intent::BringUp {
                    files_at: f.first.clone(),
                    tip: f.second.clone(),
                    paths: vec!["a.txt".to_owned()],
                },
            ))
            .unwrap();
        super::super::refresh_paths_if_left(
            &f.linked,
            &f.first,
            &f.second,
            &["a.txt".to_owned()],
            crate::vcs::RefreshScope::FilesOnly,
        )
        .unwrap();
    }
    let cut = view(&f.linked);
    let interrupted = cut
        .interrupted
        .clone()
        .expect("the marker reads interrupted");
    assert_eq!(interrupted.operation, Operation::BringUp);
    assert!(cut.busy.is_none());
    let c = open(&f.linked);
    assert_eq!(
        why(c
            .plan_bring(
                &cut,
                BringTo::BranchTip {
                    edits: EditsPolicy::Refuse
                }
            )
            .unwrap_err()),
        Why::Interrupted
    );
    let recovered = c.recover(&cut, RecoverHow::Resolve).unwrap();
    let Recovered::Finished { view, kept, .. } = recovered else {
        panic!("{recovered:?}");
    };
    assert!(kept.is_empty());
    assert_eq!(view.standing, Standing::Current { recorded: true });
    assert!(view.edits.is_empty(), "{:?}", view.edits);
    assert!(view.interrupted.is_none());
}

#[test]
fn a_finish_keeps_a_path_edited_after_the_kill_and_writes_only_what_stands_at_the_start() {
    let f = fixture();
    let seen = behind(&f);
    let at = super::At {
        dir: &f.linked,
        private_dir: &private(&f.linked),
        common_dir: &f.home.join(".git"),
    };
    {
        let (mut bracket, _) =
            Bracket::open(&f.linked, at.private_dir, &seen, || at.view(), |_, _| true).unwrap();
        bracket
            .mark(Marker::new(
                Operation::BringUp,
                None,
                Standpoint::of(&seen),
                Intent::BringUp {
                    files_at: f.first.clone(),
                    tip: f.second.clone(),
                    paths: vec!["a.txt".to_owned()],
                },
            ))
            .unwrap();
    }
    std::fs::write(f.linked.join("a.txt"), "typed after the kill\n").unwrap();
    let cut = view(&f.linked);
    let recovered = open(&f.linked).recover(&cut, RecoverHow::Resolve).unwrap();
    let Recovered::Finished { kept, .. } = recovered else {
        panic!("{recovered:?}");
    };
    assert_eq!(
        kept.len(),
        1,
        "the finish keeps the state it would not write"
    );
    assert_eq!(
        std::fs::read_to_string(f.linked.join("a.txt")).unwrap(),
        "typed after the kill\n"
    );
}

#[test]
fn a_commit_killed_after_git_committed_is_recognised_by_its_marker_and_finished() {
    let f = fixture();
    let seen = view(&f.linked);
    std::fs::write(f.linked.join("b.txt"), "b2\n").unwrap();
    let at = super::At {
        dir: &f.linked,
        private_dir: &private(&f.linked),
        common_dir: &f.home.join(".git"),
    };
    {
        let (mut bracket, _) =
            Bracket::open(&f.linked, at.private_dir, &seen, || at.view(), |_, _| true).unwrap();
        git(&f.linked, &["add", "b.txt"]);
        let tree = git(&f.linked, &["write-tree"]);
        bracket
            .mark(Marker::new(
                Operation::Commit,
                None,
                Standpoint::of(&seen),
                Intent::Commit {
                    parent: Some(f.first.clone()),
                    tree,
                    message: "made".to_owned(),
                },
            ))
            .unwrap();
        git(&f.linked, &["commit", "-q", "-m", "made"]);
    }
    let cut = view(&f.linked);
    let recovered = open(&f.linked).recover(&cut, RecoverHow::Resolve).unwrap();
    assert!(
        matches!(recovered, Recovered::Finished { .. }),
        "{recovered:?}"
    );
    assert!(recovered.view().interrupted.is_none());
}

#[test]
fn a_commit_whose_tree_a_hook_changed_is_not_recognised_and_abandon_keeps_it() {
    let f = fixture();
    let seen = view(&f.linked);
    let at = super::At {
        dir: &f.linked,
        private_dir: &private(&f.linked),
        common_dir: &f.home.join(".git"),
    };
    {
        let (mut bracket, _) =
            Bracket::open(&f.linked, at.private_dir, &seen, || at.view(), |_, _| true).unwrap();
        bracket
            .mark(Marker::new(
                Operation::Commit,
                None,
                Standpoint::of(&seen),
                Intent::Commit {
                    parent: Some(f.first.clone()),
                    tree: "0".repeat(40),
                    message: "made".to_owned(),
                },
            ))
            .unwrap();
        std::fs::write(f.linked.join("b.txt"), "b2\n").unwrap();
        git(&f.linked, &["commit", "-q", "-am", "made"]);
    }
    let cut = view(&f.linked);
    let c = open(&f.linked);
    assert_eq!(
        why(c.recover(&cut, RecoverHow::Resolve).unwrap_err()),
        Why::Moved
    );
    let made = id(&f.linked, "HEAD");
    let abandoned = c.recover(&view(&f.linked), RecoverHow::Abandon).unwrap();
    assert!(matches!(abandoned, Recovered::Abandoned { .. }));
    assert_eq!(id(&f.linked, "HEAD"), made, "the commit stands either way");
    assert!(abandoned.view().interrupted.is_none());
}

#[test]
fn a_live_holder_reads_busy_naming_its_operation_never_interrupted() {
    let f = fixture();
    let seen = view(&f.linked);
    let at = super::At {
        dir: &f.linked,
        private_dir: &private(&f.linked),
        common_dir: &f.home.join(".git"),
    };
    let (mut bracket, _) =
        Bracket::open(&f.linked, at.private_dir, &seen, || at.view(), |_, _| true).unwrap();
    bracket
        .mark(Marker::new(
            Operation::Advance,
            None,
            Standpoint::of(&seen),
            Intent::Advance {
                branch: crate::vcs::RawRefName::new("feat"),
                from: f.first.clone(),
                to: f.second.clone(),
            },
        ))
        .unwrap();
    let during = view(&f.linked);
    assert!(during.interrupted.is_none());
    match during.busy.map(|b| b.by) {
        Some(BusyBy::Rwv { operation, holder }) => {
            assert_eq!(operation, Operation::Advance);
            assert_eq!(holder.pid, std::process::id());
        }
        other => panic!("{other:?}"),
    }
    bracket.unmark().unwrap();
    assert!(view(&f.linked).busy.is_none());
}

#[cfg(unix)]
#[test]
fn a_git_whose_naming_fails_never_runs_git() {
    let f = fixture();
    let seen = view(&f.linked);
    let at = super::At {
        dir: &f.linked,
        private_dir: &private(&f.linked),
        common_dir: &f.home.join(".git"),
    };
    let (mut bracket, _) =
        Bracket::open(&f.linked, at.private_dir, &seen, || at.view(), |_, _| true).unwrap();
    bracket
        .mark(Marker::new(
            Operation::Advance,
            None,
            Standpoint::of(&seen),
            Intent::Advance {
                branch: crate::vcs::RawRefName::new("feat"),
                from: f.first.clone(),
                to: f.second.clone(),
            },
        ))
        .unwrap();
    let out = bracket
        .git(["update-ref", "refs/heads/probe", f.first.as_str()])
        .unwrap();
    assert!(out.status.success());
    assert!(
        bracket.marker().unwrap().group.is_none(),
        "cleared after exit"
    );
    git(&f.home, &["update-ref", "-d", "refs/heads/probe"]);
    std::fs::remove_file(at.private_dir.join("rwv-marker")).unwrap();
    let blocked = std::fs::Permissions::from(std::os::unix::fs::PermissionsExt::from_mode(0o500));
    std::fs::set_permissions(at.private_dir, blocked).unwrap();
    let run = bracket.git(["update-ref", "refs/heads/probe", f.first.as_str()]);
    std::fs::set_permissions(
        at.private_dir,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    assert!(run.is_err(), "the marker could not name the group");
    assert!(
        git(&f.home, &["for-each-ref", "refs/heads/probe"]).is_empty(),
        "git ran although the marker never named it"
    );
}

#[test]
fn a_bring_up_over_a_file_the_move_turns_into_a_directory_writes_it_whole() {
    let f = fixture();
    std::fs::remove_file(f.home.join("b.txt")).unwrap();
    std::fs::create_dir(f.home.join("b.txt")).unwrap();
    std::fs::write(f.home.join("b.txt/inner.txt"), "inner\n").unwrap();
    git(&f.home, &["add", "-A"]);
    git(&f.home, &["commit", "-q", "-m", "dir"]);
    let third = id(&f.home, "HEAD");
    git(&f.home, &["update-ref", "refs/heads/feat", third.as_str()]);
    let seen = view(&f.linked);
    let c = open(&f.linked);
    let plan = c
        .plan_bring(
            &seen,
            BringTo::BranchTip {
                edits: EditsPolicy::Refuse,
            },
        )
        .unwrap();
    assert!(plan.held.is_empty(), "{:?}", plan.held);
    let brought = c
        .bring(plan, None)
        .unwrap_or_else(|e| panic!("{e:#}: {:?}", view(&f.linked).interrupted));
    assert!(brought.view.edits.is_empty(), "{:?}", brought.view.edits);
    assert_eq!(
        std::fs::read_to_string(f.linked.join("b.txt/inner.txt")).unwrap(),
        "inner\n"
    );
}
