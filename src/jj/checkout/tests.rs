use super::carry::{self, Onward};
use super::whole;
use crate::cli::consent::DroppingKeptVersionsConsent;
use crate::git::shared::carry_plan::CarryDone;
use crate::git::shared::BackupRef;
use crate::git::{git_command_in_test, GitVcs};
use crate::jj::integrate::At;
use crate::jj::moved_elsewhere_tests::jj_command;
use crate::jj::write_tests::{killed_at, part, STEPS};
use crate::jj::{gix_at, JjVcs};
use crate::op_state::OpId;
use crate::vcs::{
    BackupKept, BackupName, BackupRead, BackupReading, BackupRestore, BackupVersion, BackupWitness,
    BringTo, Brought, Checkout, CommitId, ConflictKind, DestroyProof, DiscardOutcome, EditsOutcome,
    EditsPolicy, HeldState, HeldWhy, Hold, Holds, LeftWhy, On, Operation, Outcome, RawRefName,
    RecordKey, RecordRelease, RestorePointMark, Resumed, Standing, Vcs, VcsError, Version, Why,
};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_command_in_test()
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_DATE", "@1700000000 +0000")
        .env("GIT_COMMITTER_DATE", "@1700000000 +0000")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
}

fn put_file(dir: &Path, path: &str, text: &str) {
    let at = dir.join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, text).unwrap();
}

fn text(dir: &Path, path: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(path)).ok()
}

/// A checkout on `main` whose branch another checkout moved.
struct Fixture {
    _root: tempfile::TempDir,
    seat: PathBuf,
    other: PathBuf,
    from: CommitId,
}

impl Fixture {
    fn new() -> Self {
        let root = crate::tempdir().unwrap();
        let (seat, other) = (root.path().join("seat"), root.path().join("other"));
        std::fs::create_dir(&seat).unwrap();
        git(&seat, &["init", "-q", "-b", "main"]);
        for path in ["a", "b", "c", "d", "gone", "dir/e"] {
            put_file(&seat, path, &format!("{path} one\n{path} two\n"));
        }
        git(&seat, &["add", "."]);
        git(&seat, &["commit", "-qm", "base"]);
        let to = other.to_str().unwrap();
        git(&seat, &["worktree", "add", "-q", "--detach", to]);
        let from = CommitId::parse(&git(&seat, &["rev-parse", "HEAD"])).unwrap();
        Self {
            _root: root,
            seat,
            other,
            from,
        }
    }

    /// Move `main` from the other checkout to a commit `change` makes there.
    fn move_with(&self, change: impl FnOnce(&Path)) -> CommitId {
        change(&self.other);
        git(&self.other, &["add", "-A"]);
        git(&self.other, &["commit", "-qm", "moved"]);
        git(&self.other, &["update-ref", "refs/heads/main", "HEAD"]);
        self.tip()
    }

    fn tip(&self) -> CommitId {
        CommitId::parse(&git(&self.seat, &["rev-parse", "main"])).unwrap()
    }

    fn open(&self) -> Checkout {
        JjVcs.open(&self.seat).unwrap()
    }

    fn at(&self) -> (PathBuf, PathBuf) {
        let private = self.seat.join(".git");
        (self.seat.clone(), private)
    }

    fn onto_tip(&self, edits: EditsPolicy) -> Result<Brought, VcsError> {
        bring(&JjVcs, &self.seat, edits, None)
    }

    fn carry(&self) -> Brought {
        self.onto_tip(EditsPolicy::Carry).unwrap()
    }

    fn status(&self) -> String {
        git(&self.seat, &["status", "--porcelain"])
    }

    fn backup_of(&self, brought: &Brought) -> BackupName {
        match &brought.edits {
            EditsOutcome::Carried { carries, .. } => carries.last().unwrap().backup.clone(),
            EditsOutcome::SetAside { backup } => backup.clone(),
            EditsOutcome::None => panic!("nothing was kept"),
        }
    }

    fn records(&self) -> Vec<RecordKey> {
        self.open().store().view().unwrap().kept.records
    }

    fn restore(&self, name: &BackupName, what: BackupRestore) -> crate::vcs::RestoredBackup {
        let checkout = self.open();
        checkout
            .restore_backup(&checkout.view().unwrap(), name, what)
            .unwrap()
    }
}

fn bring(
    vcs: &dyn Vcs,
    dir: &Path,
    edits: EditsPolicy,
    key: Option<&RecordKey>,
) -> Result<Brought, VcsError> {
    let checkout = vcs.open(dir).unwrap();
    let plan = checkout.plan_bring(&checkout.view().unwrap(), BringTo::BranchTip { edits })?;
    checkout.bring(plan, key)
}

fn why(e: VcsError) -> Why {
    match e {
        VcsError::Refused { refusal, .. } => refusal.why,
        other => panic!("{other:?}"),
    }
}

fn every(version: Version, merge: bool, resolve: bool) -> BackupRestore {
    BackupRestore::Paths {
        paths: None,
        version,
        merge,
        resolve,
    }
}

type Change = fn(&Path);

/// What the edits do in the checkout, and what the move does elsewhere.
const CASES: &[(&str, Change, Change)] = &[
    (
        "apart, staged, unstaged and untracked",
        |seat| {
            put_file(seat, "b", "b staged\n");
            git(seat, &["add", "b"]);
            put_file(seat, "b", "b staged and more\n");
            put_file(seat, "c", "c edited\n");
            put_file(seat, "new", "untracked\n");
            put_file(seat, "added", "added\n");
            git(seat, &["add", "added"]);
            std::fs::remove_file(seat.join("d")).unwrap();
        },
        |other| {
            put_file(other, "a", "a moved\n");
            put_file(other, "dir/f", "f\n");
            std::fs::remove_file(other.join("gone")).unwrap();
        },
    ),
    (
        "two lines of one file",
        |seat| put_file(seat, "a", "a one\na edited\n"),
        |other| put_file(other, "a", "a moved\nline\na one\na two\n"),
    ),
    (
        "one line both ways, staged and more",
        |seat| {
            put_file(seat, "a", "a staged\na two\n");
            git(seat, &["add", "a"]);
            put_file(seat, "a", "a edited\na two\n");
        },
        |other| put_file(other, "a", "a moved\na two\n"),
    ),
    (
        "only the next commit conflicts",
        |seat| {
            put_file(seat, "a", "a staged\na two\n");
            git(seat, &["add", "a"]);
            put_file(seat, "a", "a one\na two\n");
        },
        |other| put_file(other, "a", "a moved\na two\n"),
    ),
    (
        "removed here, changed there",
        |seat| {
            git(seat, &["rm", "-q", "a"]);
        },
        |other| put_file(other, "a", "a moved\n"),
    ),
    (
        "changed here, removed there",
        |seat| put_file(seat, "gone", "still here\n"),
        |other| std::fs::remove_file(other.join("gone")).unwrap(),
    ),
    (
        "added both ways",
        |seat| {
            put_file(seat, "same", "mine\n");
            git(seat, &["add", "same"]);
        },
        |other| put_file(other, "same", "theirs\n"),
    ),
    (
        "binary",
        |seat| put_file(seat, "a", "\0mine"),
        |other| put_file(other, "a", "\0theirs"),
    ),
    (
        "derived content",
        |seat| {
            put_file(seat, "gen", "mine\n");
            git(seat, &["add", "gen"]);
        },
        |other| {
            put_file(other, ".gitattributes", "gen merge=rwv-ours\n");
            put_file(other, "gen", "theirs\n");
        },
    ),
    (
        "a file for a directory",
        |seat| put_file(seat, "c", "c edited\n"),
        |other| {
            std::fs::remove_dir_all(other.join("dir")).unwrap();
            put_file(other, "dir", "a file now\n");
            std::fs::remove_file(other.join("gone")).unwrap();
            put_file(other, "gone/now", "a directory now\n");
        },
    ),
];

fn stands(dir: &Path) -> [String; 3] {
    [
        git(dir, &["ls-files", "-s"]),
        git(dir, &["status", "--porcelain"]),
        git(dir, &["rev-parse", "--abbrev-ref", "HEAD"]),
    ]
}

fn told(edits: &EditsOutcome) -> String {
    match edits {
        EditsOutcome::Carried { carries, held } => carries
            .iter()
            .map(|c| {
                format!(
                    "{} {} {} {:?} {:?} {held:?}\n",
                    c.branch, c.from, c.stands_on, c.conflicts, c.kept_in_backup
                )
            })
            .collect(),
        EditsOutcome::SetAside { .. } => "set aside".to_owned(),
        EditsOutcome::None => "none".to_owned(),
    }
}

#[test]
fn edits_are_carried_as_the_git_backend_carries_them() {
    as_the_git_backend_does(EditsPolicy::Carry);
}

#[test]
fn edits_are_set_aside_as_the_git_backend_sets_them() {
    as_the_git_backend_does(EditsPolicy::SetAside);
}

fn as_the_git_backend_does(policy: EditsPolicy) {
    for (case, edit, moved) in CASES {
        let [jj, by_git] = [&JjVcs as &dyn Vcs, &GitVcs].map(|vcs| {
            let f = Fixture::new();
            edit(&f.seat);
            f.move_with(moved);
            let brought = bring(vcs, &f.seat, policy, None).unwrap();
            let view = vcs.open(&f.seat).unwrap().view().unwrap();
            assert!(
                matches!(view.standing, Standing::Current { .. }),
                "{case}: {:?}",
                view.standing
            );
            let mut wrote = brought.wrote.clone();
            wrote.sort();
            (stands(&f.seat), told(&brought.edits), wrote)
        });
        assert_eq!(jj, by_git, "{policy:?}, {case}");
    }
}

#[test]
fn an_edit_of_a_file_with_a_merge_attribute_is_carried_as_the_git_backend_carries_it() {
    let lines = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
    for attribute in [
        "-merge",
        "binary",
        "merge=union",
        #[cfg(not(windows))]
        "merge=mine",
        #[cfg(not(windows))]
        "merge=fails",
    ] {
        let [jj, by_git] = [&JjVcs as &dyn Vcs, &GitVcs].map(|vcs| {
            let f = Fixture::new();
            for (name, runs) in [("mine", "echo driven > %A"), ("fails", "exit 1")] {
                let key = format!("merge.{name}.driver");
                git(&f.seat, &["config", &key, runs]);
            }
            f.move_with(|other| {
                put_file(other, "f", lines);
                put_file(other, ".gitattributes", &format!("f {attribute}\n"));
            });
            git(&f.seat, &["reset", "-q", "--hard"]);
            put_file(&f.seat, "f", &lines.replace('9', "nine"));
            f.move_with(|other| put_file(other, "f", &lines.replace('1', "one")));
            let brought = bring(vcs, &f.seat, EditsPolicy::Carry, None).unwrap();
            (stands(&f.seat), told(&brought.edits), text(&f.seat, "f"))
        });
        assert_eq!(jj, by_git, "{attribute}");
    }
}

#[test]
fn a_carry_keeps_every_kind_of_edit_and_leaves_the_checkout_current() {
    let f = Fixture::new();
    let (_, edit, moved) = CASES[0];
    edit(&f.seat);
    let tip = f.move_with(moved);
    let brought = f.carry();
    assert_eq!(text(&f.seat, "a").as_deref(), Some("a moved\n"));
    assert_eq!(text(&f.seat, "b").as_deref(), Some("b staged and more\n"));
    assert_eq!(git(&f.seat, &["show", ":b"]), "b staged");
    assert_eq!(f.status(), "A  added\nMM b\n M c\n D d\n?? new");
    assert_eq!(brought.view.on.commit(), Some(&tip));
    assert!(brought.view.stopped.is_none());
    let [key] = &f.records()[..] else {
        panic!("{:?}", f.records())
    };
    let store = f.open().store().clone();
    let done = store.record(key).unwrap().unwrap().done;
    let Some(Outcome::Brought { edits, .. }) = done else {
        panic!("{done:?}")
    };
    assert_eq!(edits, brought.edits);
    store.release(key, RecordRelease::All).unwrap();
    assert!(f.records().is_empty());
}

#[test]
fn a_carried_conflict_stands_in_git_as_an_unmerged_path() {
    let f = Fixture::new();
    let (_, edit, moved) = CASES[2];
    edit(&f.seat);
    f.move_with(moved);
    let brought = f.carry();
    assert_eq!(f.status(), "UU a");
    assert_eq!(git(&f.seat, &["show", ":2:a"]), "a moved\na two");
    assert_eq!(git(&f.seat, &["show", ":3:a"]), "a edited\na two");
    let left = text(&f.seat, "a").unwrap();
    let at = |line: &str| left.lines().position(|l| l.starts_with(line));
    assert!(
        at("<<<<<<<") < at("a moved") && at("a moved") < at("======="),
        "{left}"
    );
    assert!(
        at("=======") < at("a edited") && at("a edited") < at(">>>>>>>"),
        "{left}"
    );
    let EditsOutcome::Carried { carries, .. } = &brought.edits else {
        panic!("{:?}", brought.edits)
    };
    assert_eq!(carries[0].conflicts[0].kind, ConflictKind::Content);
    assert_eq!(carries[0].kept_in_backup[0].version, Version::NextCommit);
}

#[test]
fn untracked_files_are_listed_by_name_whatever_order_the_disk_gives() {
    let f = Fixture::new();
    let mut names: Vec<String> = (0..30)
        .map(|n| format!("untracked-{}", 10 + n * 7 % 30))
        .collect();
    for name in &names {
        put_file(&f.seat, name, "new\n");
    }
    names.sort();
    assert_eq!(f.open().view().unwrap().reported_paths(), names);
}

#[test]
fn an_untracked_file_is_listed_whatever_git_is_told_to_show() {
    for shown in ["no", "normal", "all"] {
        let f = Fixture::new();
        git(&f.seat, &["config", "status.showUntrackedFiles", shown]);
        put_file(&f.seat, "sub/new", "mine\n");
        let listed = f.open().view().unwrap().reported_paths();
        assert_eq!(listed, ["sub/new"], "{shown}");
    }
}

#[test]
fn an_untracked_file_where_the_branch_adds_one_holds_a_carry() {
    let f = Fixture::new();
    put_file(&f.seat, "c", "c edited\n");
    put_file(&f.seat, "new", "mine\n");
    f.move_with(|other| put_file(other, "new", "theirs\n"));
    for edits in [EditsPolicy::Carry, EditsPolicy::SetAside] {
        let Why::EditsHeld(held) = why(f.onto_tip(edits).unwrap_err()) else {
            panic!("not held")
        };
        assert_eq!(
            (held[0].path.as_str(), held[0].why),
            ("new", HeldWhy::InTheWay)
        );
        assert_eq!(text(&f.seat, "new").as_deref(), Some("mine\n"));
        assert_eq!(text(&f.seat, "c").as_deref(), Some("c edited\n"));
    }
}

/// `f`'s edit of `a` carried with a conflict onto a branch that moved on, or
/// went, before the carry was over.
fn held(f: &Fixture, then: impl FnOnce(&Fixture)) -> Hold {
    let (_, edit, moved) = CASES[2];
    edit(&f.seat);
    let onto = f.move_with(moved);
    let brought = f.carry();
    then(f);
    let backup = f.backup_of(&brought);
    let repo = gix_at(&f.seat).unwrap();
    let kept = whole::backup_tip(&repo, &backup).unwrap();
    let plan = whole::read(&repo, &kept).unwrap().plan.unwrap();
    let (dir, private) = f.at();
    let at = At {
        dir: &dir,
        private_dir: &private,
        common_dir: &private,
    };
    let branch = RawRefName::new("main");
    let onward = carry::stand_on(&at, &branch, (&f.from, &onto)).unwrap();
    let Onward::Held(hold) = &onward else {
        panic!("not held")
    };
    let done = CarryDone {
        backup: BackupRef {
            name: backup.as_str().to_owned(),
            commit: kept.as_str().to_owned(),
        },
        plan: plan.as_str().to_owned(),
        finish_backup: None,
    };
    carry::record(&at, &branch, &onto, &[done], onward.hold()).unwrap();
    let view = f.open().view().unwrap();
    let stopped = view.stopped.unwrap();
    assert_eq!(view.on, On::Detached { at: onto });
    assert_eq!(stopped.hold, Some(hold.hold()));
    let record = f.open().store().record(&stopped.record.unwrap());
    assert_eq!(record.unwrap().unwrap().stop, Some(hold.hold()));
    hold.hold()
}

fn resume(f: &Fixture) -> Result<Brought, VcsError> {
    let checkout = f.open();
    match checkout.resume(&checkout.view().unwrap())? {
        Resumed::Carry(brought) => Ok(brought),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_carry_the_branch_moved_on_from_is_resumed_onto_its_tip() {
    let f = Fixture::new();
    let hold = held(&f, |f| {
        f.move_with(|other| put_file(other, "c", "c moved too\n"));
    });
    assert_eq!(hold, Hold::ConflictsBeforeMovingOn { to: f.tip() });
    assert_eq!(why(resume(&f).unwrap_err()), Why::Stopped);
    put_file(&f.seat, "a", "a resolved\na two\n");
    git(&f.seat, &["add", "a"]);
    let brought = resume(&f).unwrap();
    let EditsOutcome::Carried { carries, held } = &brought.edits else {
        panic!("{:?}", brought.edits)
    };
    assert_eq!((carries.len(), held), (2, &None));
    assert_eq!(
        brought.view.on,
        On::Branch {
            name: RawRefName::new("main"),
            tip: Some(f.tip())
        }
    );
    assert!(brought.view.stopped.is_none());
    assert_eq!(text(&f.seat, "c").as_deref(), Some("c moved too\n"));
    assert_eq!(f.status(), "M  a");
}

#[test]
fn a_carry_whose_branch_went_waits_until_it_is_back() {
    let f = Fixture::new();
    let onto = std::cell::RefCell::new(None);
    let hold = held(&f, |f| {
        *onto.borrow_mut() = Some(f.tip());
        git(&f.other, &["update-ref", "-d", "refs/heads/main"]);
    });
    assert_eq!(hold, Hold::BranchGone);
    put_file(&f.seat, "a", "a resolved\n");
    git(&f.seat, &["add", "a"]);
    let EditsOutcome::Carried { held, .. } = resume(&f).unwrap().edits else {
        panic!("no carry")
    };
    assert_eq!(held, Some(Hold::BranchGone));
    let onto = onto.into_inner().unwrap();
    git(&f.other, &["update-ref", "refs/heads/main", onto.as_str()]);
    let brought = resume(&f).unwrap();
    assert!(brought.view.stopped.is_none());
    assert_eq!(brought.view.on.branch(), Some(&RawRefName::new("main")));
    assert_eq!(f.status(), "M  a");
}

#[test]
fn a_carry_whose_branch_another_checkout_took_waits() {
    let f = Fixture::new();
    let hold = held(&f, |f| {
        git(
            &f.other,
            &["switch", "-q", "--ignore-other-worktrees", "main"],
        );
    });
    assert_eq!(hold, Hold::BranchElsewhere(f.other.clone()));
}

/// `f`'s carry, in a process of its own that is killed at `step`.
fn killed(f: &Fixture, test: &str, step: &str) {
    let part = serde_json::json!(f.seat);
    killed_at(step, &format!("jj::checkout::tests::{test}"), &part);
}

fn is_the_killed_one() -> bool {
    let Some(part) = part() else {
        return false;
    };
    let seat = PathBuf::from(part.as_str().unwrap());
    bring(&JjVcs, &seat, EditsPolicy::Carry, None).unwrap();
    true
}

/// The steps a write of a checkout's whole state has.
fn whole_steps() -> impl Iterator<Item = (&'static str, bool)> {
    let not_there = ["store-checked", "store-head", "store-published"];
    STEPS
        .into_iter()
        .filter(move |(step, _)| !not_there.contains(step))
}

#[test]
fn a_carry_killed_at_any_step_is_put_back_or_finished_whole_by_the_next_open() {
    if is_the_killed_one() {
        return;
    }
    let test = "a_carry_killed_at_any_step_is_put_back_or_finished_whole_by_the_next_open";
    for (step, finished) in whole_steps() {
        let f = Fixture::new();
        let (_, edit, moved) = CASES[0];
        edit(&f.seat);
        let was = f.status();
        f.move_with(moved);
        killed(&f, test, step);
        let view = f.open().view().unwrap();
        assert!(view.busy.is_none(), "after {step}");
        if finished {
            assert!(matches!(view.standing, Standing::Current { .. }), "{step}");
        } else {
            let files_at = f.from.clone();
            assert_eq!(view.standing, Standing::Behind { files_at }, "after {step}");
            assert!(f.records().is_empty(), "after {step}");
            let back = git(&f.seat, &["stash", "create"]);
            assert_eq!(text(&f.seat, "a").as_deref(), Some("a one\na two\n"));
            assert!(!was.is_empty() && !back.is_empty());
            f.carry();
        }
        assert_eq!(f.status(), "A  added\nMM b\n M c\n D d\n?? new");
        assert_eq!(text(&f.seat, "a").as_deref(), Some("a moved\n"));
        assert_eq!(f.records().len(), 1);
    }
}

#[test]
fn a_carry_put_back_after_a_kill_keeps_an_edit_made_since() {
    if is_the_killed_one() {
        return;
    }
    let f = Fixture::new();
    let (_, edit, moved) = CASES[0];
    edit(&f.seat);
    f.move_with(moved);
    let test = "a_carry_put_back_after_a_kill_keeps_an_edit_made_since";
    killed(&f, test, "store-files");
    put_file(&f.seat, "a", "typed since\n");
    let view = f.open().view().unwrap();
    assert_eq!(
        view.standing,
        Standing::Behind {
            files_at: f.from.clone()
        }
    );
    assert_eq!(text(&f.seat, "a").as_deref(), Some("typed since\n"));
    assert_eq!(
        text(&f.seat, "gone").as_deref(),
        Some("gone one\ngone two\n")
    );
    assert!(f.records().is_empty());
}

#[test]
fn a_restore_point_a_killed_restore_renames_is_held_until_the_next_open_settles_it() {
    if let Some(part) = part() {
        let checkout = JjVcs
            .open(Path::new(part["seat"].as_str().unwrap()))
            .unwrap();
        let name = BackupName::new(part["name"].as_str().unwrap());
        let what = every(Version::Working, false, false);
        let _ = checkout.restore_backup(&checkout.view().unwrap(), &name, what);
        return;
    }
    let test = "a_restore_point_a_killed_restore_renames_is_held_until_the_next_open_settles_it";
    for (step, finished) in [("store-files", false), ("store-marked", true)] {
        let f = Fixture::new();
        put_file(&f.seat, "a", "a edited\n");
        f.move_with(|other| put_file(other, "a", "a moved\n"));
        let name = f.backup_of(&f.onto_tip(EditsPolicy::SetAside).unwrap());
        f.restore(&name, every(Version::NextCommit, false, false));
        let part = serde_json::json!({"seat": f.seat, "name": name.as_str()});
        killed_at(step, &format!("jj::checkout::tests::{test}"), &part);

        let other = gix_at(&f.other).unwrap();
        let named = super::backups::guard(&other, std::slice::from_ref(&name)).unwrap();
        let held = named[0].held.as_ref().map(|by| by.state.clone());
        let interrupted = HeldState::Interrupted(Operation::RestoreBackup);
        assert_eq!(held, finished.then_some(interrupted), "{step}");

        let settled = JjVcs.open(&f.other).unwrap().store().view().unwrap();
        let stands = settled.kept.backups.iter().any(|b| b.name == name);
        assert_eq!(stands, !finished, "{step}");
    }
}

#[test]
fn a_set_aside_takes_the_edits_out_and_its_key_says_where_they_are() {
    let f = Fixture::new();
    let (_, edit, moved) = CASES[2];
    edit(&f.seat);
    f.move_with(moved);
    let key = RecordKey::Op {
        op: OpId::new_now(),
        n: 1,
    };
    let brought = bring(&JjVcs, &f.seat, EditsPolicy::SetAside, Some(&key)).unwrap();
    assert_eq!(f.status(), "");
    assert_eq!(text(&f.seat, "a").as_deref(), Some("a moved\na two\n"));
    let done = f.open().store().record(&key).unwrap().unwrap().done;
    let Some(Outcome::Brought { edits, .. }) = done else {
        panic!("{done:?}")
    };
    assert_eq!(edits, brought.edits);
}

#[test]
fn a_set_aside_whose_every_edit_is_restored_is_named_taken_back() {
    let f = Fixture::new();
    put_file(&f.seat, "a", "a edited\n");
    f.move_with(|other| put_file(other, "a", "a moved\n"));
    let name = f.backup_of(&f.onto_tip(EditsPolicy::SetAside).unwrap());
    let some = BackupRestore::Paths {
        paths: Some(vec!["c".to_owned()]),
        version: Version::Working,
        merge: false,
        resolve: false,
    };
    assert_eq!(f.restore(&name, some).taken_back, None);
    f.restore(&name, every(Version::NextCommit, false, false));
    let restored = f.restore(&name, every(Version::Working, false, false));
    assert_eq!(restored.wrote, ["a"]);
    assert_eq!(text(&f.seat, "a").as_deref(), Some("a edited\n"));
    let taken = restored.taken_back.unwrap();
    let backups = f.open().store().view().unwrap().kept.backups;
    let named = |name: &BackupName| backups.iter().any(|b| b.name == *name);
    assert!(named(&taken) && !named(&name), "{backups:?}");
}

#[test]
fn a_restore_merges_a_version_onto_what_stands() {
    let f = Fixture::new();
    put_file(&f.seat, "a", "a one\na edited\n");
    f.move_with(|other| put_file(other, "a", "a moved\nline\na one\na two\n"));
    let name = f.backup_of(&f.onto_tip(EditsPolicy::SetAside).unwrap());
    f.restore(&name, every(Version::Working, true, false));
    assert_eq!(
        text(&f.seat, "a").as_deref(),
        Some("a moved\nline\na one\na edited\n")
    );
}

#[test]
fn a_restore_refuses_a_conflicted_path_unless_told_to_resolve_it() {
    let f = Fixture::new();
    let (_, edit, moved) = CASES[2];
    edit(&f.seat);
    f.move_with(moved);
    let name = f.backup_of(&f.carry());
    let checkout = f.open();
    let seen = checkout.view().unwrap();
    let refused = checkout
        .restore_backup(&seen, &name, every(Version::NextCommit, false, false))
        .unwrap_err();
    assert!(matches!(why(refused), Why::EditsHeld(_)));
    f.restore(&name, every(Version::NextCommit, false, true));
    assert_eq!(git(&f.seat, &["show", ":a"]), "a staged\na two");
}

#[test]
fn a_whole_restore_sets_the_checkout_back_and_its_branch_takes_it_again() {
    for policy in [
        EditsPolicy::Carry,
        EditsPolicy::SetAside,
        EditsPolicy::Refuse,
    ] {
        let f = Fixture::new();
        let (_, edit, moved) = CASES[0];
        edit(&f.seat);
        f.move_with(moved);
        let before = whole::now(&gix_at(&f.seat).unwrap()).unwrap();
        let name = f.backup_of(&f.carry());
        let restored = f.restore(&name, BackupRestore::Whole);
        assert_eq!(whole::now(&gix_at(&f.seat).unwrap()).unwrap(), before);
        assert_eq!(restored.view.on, On::Detached { at: f.from.clone() });
        let stopped = restored.view.stopped.unwrap();
        assert_eq!(stopped.hold, Some(Hold::SetBack));
        assert_eq!(stopped.moves_when_done, Some(RawRefName::new("main")));
        assert_eq!(why(resume(&f).unwrap_err()), Why::Unsupported);

        let brought = f.onto_tip(policy).unwrap();
        assert_eq!(
            brought.view.on,
            On::Branch {
                name: RawRefName::new("main"),
                tip: Some(f.tip())
            }
        );
        assert!(matches!(brought.view.standing, Standing::Current { .. }));
        assert!(brought.view.stopped.is_none(), "{policy:?}");
        let expected = match policy {
            EditsPolicy::SetAside => "?? new",
            _ => "A  added\nMM b\n M c\n D d\n?? new",
        };
        assert_eq!(f.status(), expected, "{policy:?}");
    }
}

#[test]
fn a_file_set_back_with_other_line_ends_is_no_edit_to_git() {
    let f = Fixture::new();
    git(&f.seat, &["config", "core.autocrlf", "true"]);
    let (_, edit, moved) = CASES[0];
    edit(&f.seat);
    f.move_with(moved);
    let name = f.backup_of(&f.carry());
    f.restore(&name, BackupRestore::Whole);
    f.onto_tip(EditsPolicy::SetAside).unwrap();
    let c = std::fs::read_to_string(f.seat.join("c")).unwrap();
    assert_eq!(c, "c one\r\nc two\r\n");
    assert_eq!(f.status(), "?? new");
    assert_eq!(git(&f.seat, &["diff-files", "--name-only"]), "");
}

#[test]
fn both_backends_read_a_restore_point_alike() {
    let f = Fixture::new();
    let (_, edit, moved) = CASES[2];
    edit(&f.seat);
    put_file(&f.seat, "meant", "meant\n");
    git(&f.seat, &["add", "-N", "meant"]);
    put_file(&f.seat, "new", "untracked\n");
    f.move_with(moved);
    let carried = f.backup_of(&f.carry());
    let jj = f.open();
    let by_git = GitVcs.open(&f.seat).unwrap();
    let kept = [&jj, &by_git].map(|checkout| {
        let (kept, _) = checkout
            .keep_edits(&checkout.view().unwrap())
            .unwrap()
            .unwrap();
        kept.backup().name.clone()
    });
    let version = |path: &str, version| BackupRead::Version {
        path: path.to_owned(),
        version,
    };
    let seen = jj.view().unwrap();
    for name in kept.iter().chain([&carried]) {
        let mut reads = vec![BackupRead::List, BackupRead::History];
        for path in ["a", "c", "new", "meant", "absent"] {
            reads.push(version(path, BackupVersion::Working));
            reads.push(version(path, BackupVersion::NextCommit));
            if *name == carried {
                reads.push(version(path, BackupVersion::Carried));
            }
        }
        for read in reads {
            assert_eq!(
                jj.read_backup(&seen, name, read.clone()).unwrap(),
                by_git.read_backup(&seen, name, read.clone()).unwrap(),
                "{name} {read:?}"
            );
        }
    }
    let list = jj.read_backup(&seen, &kept[0], BackupRead::List).unwrap();
    assert_eq!(list, BackupReading::Paths(Vec::new()), "what stands");
    let repo = gix_at(&f.seat).unwrap();
    let [jj, by_git] = kept.map(|name| {
        let tip = whole::backup_tip(&repo, &name).unwrap();
        whole::read(&repo, &tip).unwrap().state
    });
    assert_eq!(jj, by_git);
}

#[test]
fn a_restore_point_a_record_names_is_anchored_again() {
    let f = Fixture::new();
    put_file(&f.seat, "c", "c edited\n");
    f.move_with(|other| put_file(other, "a", "a moved\n"));
    let name = f.backup_of(&f.carry());
    assert!(f.open().view().unwrap().unanchored.is_empty());
    let at = format!("refs/rwv/backup/{name}");
    let tip = git(
        &f.seat,
        &["for-each-ref", "--format=%(objectname) %(refname)"],
    );
    let (tip, at) = tip
        .lines()
        .find_map(|line| {
            line.split_once(' ')
                .filter(|(_, r)| r.ends_with(name.as_str()))
        })
        .unwrap_or_else(|| panic!("{at}: {tip}"));
    git(&f.seat, &["update-ref", "-d", at]);
    let checkout = f.open();
    let seen = checkout.view().unwrap();
    assert_eq!(seen.unanchored, [name]);
    let (view, _) = checkout.anchor_backups(&seen).unwrap();
    assert!(view.unanchored.is_empty());
    assert_eq!(git(&f.seat, &["rev-parse", at]), tip);
}

#[test]
fn a_restore_point_a_stopped_checkout_names_is_not_dropped() {
    let f = Fixture::new();
    put_file(&f.seat, "c", "c edited\n");
    f.move_with(|other| put_file(other, "a", "a moved\n"));
    let name = f.backup_of(&f.carry());
    let common_dir = f.seat.join(".git");
    assert!(super::backups::droppable(&common_dir, &name).is_ok());
    f.restore(&name, BackupRestore::Whole);
    let refused = super::backups::droppable(&common_dir, &name).unwrap_err();
    assert_eq!(why(refused), Why::HeldBy(f.seat.clone()));
}

#[test]
fn a_set_aside_is_dropped_only_by_consent_and_never_while_a_checkout_names_it() {
    let f = Fixture::new();
    put_file(&f.seat, "c", "c edited\n");
    f.move_with(|other| put_file(other, "a", "a moved\n"));
    let name = f.backup_of(&f.onto_tip(EditsPolicy::SetAside).unwrap());
    let drop_named = |consent| {
        let checkout = f.open();
        let store = checkout.store();
        let kept = store.view().unwrap().kept.backups;
        let backup = kept.into_iter().find(|b| b.name == name).unwrap();
        let witness = BackupWitness::listed(store.id().clone(), backup);
        DestroyProof::named_backup(&JjVcs, &f.seat, witness, consent).unwrap()
    };
    let consent = || Some(DroppingKeptVersionsConsent::granted());

    assert_eq!(drop_named(None).unwrap_err(), BackupKept::SoleHome);
    assert!(drop_named(consent()).is_ok());
    f.restore(&name, BackupRestore::Whole);
    let refused = drop_named(consent()).unwrap_err();
    assert!(matches!(refused, BackupKept::Held(by) if by.by == f.seat));
}

#[test]
fn a_restore_leaves_a_path_changed_since_it_kept_what_stood() {
    let f = Fixture::new();
    let repo = gix_at(&f.seat).unwrap();
    let from = whole::now(&repo).unwrap();
    put_file(&f.seat, "a", "wanted\n");
    put_file(&f.seat, "c", "wanted\n");
    let to = whole::now(&repo).unwrap();
    put_file(&f.seat, "a", "typed since\n");
    git(&f.seat, &["checkout", "-q", "c"]);
    let mut out = crate::git::shared::restore_backup::Wrote::default();
    whole::write(&f.seat, (&from, &to), &mut out, || Ok(())).unwrap();
    assert_eq!(out.left.get("a"), Some(&LeftWhy::ChangedSince));
    assert_eq!(text(&f.seat, "a").as_deref(), Some("typed since\n"));
    assert_eq!(text(&f.seat, "c").as_deref(), Some("wanted\n"));
}

#[test]
fn a_restore_leaves_a_path_staged_while_it_wrote_the_files() {
    let f = Fixture::new();
    let repo = gix_at(&f.seat).unwrap();
    let from = whole::now(&repo).unwrap();
    for path in ["a", "c"] {
        put_file(&f.seat, path, "wanted\n");
        git(&f.seat, &["add", path]);
    }
    let to = whole::now(&repo).unwrap();
    git(&f.seat, &["reset", "-q", "--hard"]);
    let mut out = crate::git::shared::restore_backup::Wrote::default();
    whole::write(&f.seat, (&from, &to), &mut out, || {
        put_file(&f.seat, "a", "staged since\n");
        git(&f.seat, &["add", "a"]);
        Ok(())
    })
    .unwrap();
    assert_eq!(out.left.get("a"), Some(&LeftWhy::ChangedSince));
    assert_eq!(git(&f.seat, &["show", ":a"]), "staged since");
    assert_eq!(git(&f.seat, &["show", ":c"]), "wanted");
}

#[test]
fn a_carry_over_a_path_git_does_not_compare_is_held_before_it_writes() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let f = Fixture::new();
        put_file(&f.seat, "c", "c edited\n");
        git(&f.seat, &["update-index", flag, "a"]);
        f.move_with(|other| put_file(other, "a", "a moved\n"));
        let checkout = f.open();
        let edits = EditsPolicy::Carry;
        let plan = checkout
            .plan_bring(&checkout.view().unwrap(), BringTo::BranchTip { edits })
            .unwrap();
        let held: Vec<_> = plan.held.iter().map(|h| (h.path.as_str(), h.why)).collect();
        assert_eq!(held, [("a", HeldWhy::NotCompared)], "{flag}");
    }
}

#[cfg(windows)]
#[test]
fn a_carry_that_needs_a_merge_driver_is_refused_and_the_edit_stands() {
    let f = Fixture::new();
    put_file(&f.seat, "a", "a edited\n");
    git(
        &f.seat,
        &["config", "merge.mine.driver", "echo driven > %A"],
    );
    put_file(&f.seat, ".git/info/attributes", "a merge=mine\n");
    f.move_with(|other| put_file(other, "a", "a moved\n"));
    let stands = || (f.status(), text(&f.seat, "a"), f.open().view().unwrap().on);
    let before = stands();
    match why(f.onto_tip(EditsPolicy::Carry).unwrap_err()) {
        Why::MergeDriver(said) => assert!(said.contains("mine (for a)"), "{said}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(stands(), before);
}

#[cfg(not(windows))]
#[test]
fn a_merge_driver_that_fails_leaves_a_conflict_and_what_was_said_of_it() {
    let f = Fixture::new();
    put_file(&f.seat, "a", "a edited\n");
    git(&f.seat, &["config", "merge.broken.driver", "exit 1"]);
    put_file(&f.seat, ".git/info/attributes", "a merge=broken\n");
    f.move_with(|other| put_file(other, "a", "a moved\n"));
    let brought = f.carry();
    let EditsOutcome::Carried { carries, .. } = &brought.edits else {
        panic!("{:?}", brought.edits)
    };
    assert_eq!(carries[0].conflicts[0].path, "a");
    let said = &carries[0].vcs_said;
    assert!(said.contains("driver"), "{said:?}");
    assert_eq!(f.status(), "UU a");
}

#[test]
fn files_are_written_as_the_checkouts_own_attributes_say() {
    let f = Fixture::new();
    put_file(&f.seat, "c", "c edited\n");
    f.move_with(|other| {
        put_file(other, ".gitattributes", "crlf eol=crlf\n");
        put_file(other, "crlf", "one\r\ntwo\r\n");
        put_file(other, "run", "#!/bin/sh\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(other.join("run"), mode).unwrap();
            std::os::unix::fs::symlink("a", other.join("link")).unwrap();
        }
    });
    f.carry();
    assert_eq!(text(&f.seat, "crlf").as_deref(), Some("one\r\ntwo\r\n"));
    assert_eq!(f.status(), " M c");
}

const CONVERTED: &str = "crlf text eol=crlf\nwide text working-tree-encoding=UTF-16LE-BOM\n";

/// The settings that decide the line ends of a text file with no `eol`.
/// The machine's own git config may set `core.autocrlf`, which goes before
/// `core.eol`, and rwv in this process reads it where the test's git does not.
const LINE_ENDS: [&[(&str, &str)]; 5] = [
    &[],
    &[("core.autocrlf", "true")],
    &[("core.autocrlf", "input")],
    &[("core.autocrlf", "false"), ("core.eol", "lf")],
    &[("core.autocrlf", "false"), ("core.eol", "crlf")],
];

fn git_fed(dir: &Path, args: &[&str], stdin: &[u8]) -> Vec<u8> {
    let mut fed = git_command_in_test();
    fed.args(args).current_dir(dir);
    fed.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut fed = fed.spawn().unwrap();
    fed.stdin.take().unwrap().write_all(stdin).unwrap();
    let out = fed.wait_with_output().unwrap();
    assert!(out.status.success(), "git {args:?}");
    out.stdout
}

/// The two converted files with `line` in each, as git writes them at `dir`.
fn converted(dir: &Path, line: &str) -> [(&'static str, Vec<u8>); 2] {
    let wide: Vec<u8> = format!("\u{feff}h\u{e9}\n{line}\n")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let stored = git_fed(dir, &["hash-object", "-w", "--path=wide", "--stdin"], &wide);
    let stored = String::from_utf8(stored).unwrap();
    let wide = git_fed(
        dir,
        &["cat-file", "--filters", "--path=wide", stored.trim_end()],
        b"",
    );
    assert!(wide.starts_with(b"\xff\xfeh\0"), "{}", wide.escape_ascii());
    [
        ("crlf", format!("one\r\n{line}\r\n").into_bytes()),
        ("wide", wide),
    ]
}

fn put_converted(dir: &Path, line: &str) {
    for (path, bytes) in converted(dir, line) {
        std::fs::write(dir.join(path), bytes).unwrap();
    }
}

fn assert_converted(dir: &Path, line: &str, case: &str) {
    for (path, bytes) in converted(dir, line) {
        let stands = std::fs::read(dir.join(path)).unwrap();
        let [stands, wanted] = [stands, bytes].map(|b| b.escape_ascii().to_string());
        assert_eq!(stands, wanted, "{path}, {case}");
    }
}

/// A seat whose branch holds the two converted files, with `base` in each.
fn converting(line_ends: &[(&str, &str)]) -> Fixture {
    let mut f = Fixture::new();
    for (name, value) in line_ends {
        git(&f.seat, &["config", name, value]);
    }
    put_file(&f.seat, ".gitattributes", CONVERTED);
    put_converted(&f.seat, "base");
    git(&f.seat, &["add", "."]);
    git(&f.seat, &["commit", "-qm", "converted"]);
    git(&f.other, &["checkout", "-q", "--detach", "main"]);
    f.from = f.tip();
    f
}

#[test]
fn a_carry_and_a_restore_write_converted_files_as_git_does() {
    for line_ends in LINE_ENDS {
        let case = &format!("{line_ends:?}");
        let f = converting(line_ends);
        put_file(&f.seat, "c", "c edited\n");
        f.move_with(|other| put_converted(other, "moved"));
        f.carry();
        assert_converted(&f.seat, "moved", case);
        assert_eq!(f.status(), " M c", "{case}");

        let f = converting(line_ends);
        put_converted(&f.seat, "edited");
        f.move_with(|other| put_converted(other, "moved"));
        let name = f.backup_of(&f.onto_tip(EditsPolicy::SetAside).unwrap());
        assert_converted(&f.seat, "moved", case);
        assert_eq!(f.status(), "", "{case}");
        let restored = f.restore(&name, every(Version::Working, false, false));
        assert!(restored.left.is_empty(), "{case}: {:?}", restored.left);
        assert_converted(&f.seat, "edited", case);
        assert_eq!(f.status(), " M crlf\n M wide", "{case}");
    }
}

#[test]
fn a_carry_of_a_file_git_cannot_convert_is_refused_by_name_and_writes_nothing() {
    let f = Fixture::new();
    put_file(&f.seat, "c", "c edited\n");
    f.move_with(|other| {
        put_file(other, "a", "a moved\n");
        put_file(other, "odd", "odd\n");
        git(other, &["add", "odd"]);
        git(other, &["update-index", "--assume-unchanged", "odd"]);
        put_file(
            other,
            ".gitattributes",
            "odd working-tree-encoding=NONSENSE\n",
        );
    });
    let before = f.status();
    let refused = format!("{:#}", f.onto_tip(EditsPolicy::Carry).unwrap_err());
    assert!(refused.contains("write odd"), "{refused}");
    assert!(
        refused.contains("working-tree-encoding=NONSENSE"),
        "{refused}"
    );
    assert_eq!(f.status(), before);
    assert_eq!(text(&f.seat, "a").as_deref(), Some("a one\na two\n"));
    assert!(f.open().view().unwrap().interrupted.is_none());
    let backups = f.open().store().view().unwrap().kept.backups;
    assert!(backups.is_empty(), "kept before it refused: {backups:?}");
}

#[test]
fn a_discarded_change_puts_a_converted_file_back_as_git_writes_it() {
    for line_ends in LINE_ENDS {
        let case = &format!("{line_ends:?}");
        let f = converting(line_ends);
        put_converted(&f.seat, "generated");
        let captured = converted(&f.seat, "generated");
        let changes = captured
            .each_ref()
            .map(|(path, bytes)| (Path::new(path), &bytes[..]));
        let (outcomes, _) = f.open().discard_captured(&changes).unwrap();
        assert_eq!(outcomes, [DiscardOutcome::Discarded; 2], "{case}");
        assert_converted(&f.seat, "base", case);
        assert_eq!(f.status(), "", "{case}");
    }
}

#[cfg(unix)]
#[test]
fn a_backslash_in_a_name_is_no_directory_to_a_stage_or_a_discard() {
    let f = Fixture::new();
    let name = r"odd\name";
    put_file(&f.seat, name, "committed\n");
    git(&f.seat, &["add", name]);
    git(&f.seat, &["commit", "-qm", "an odd name"]);
    let staged = crate::vcs::Staging::Content {
        path: Path::new(name),
        bytes: b"staged\n",
    };
    f.open().stage(staged).unwrap();
    assert_eq!(git(&f.seat, &["show", &format!(":{name}")]), "staged");
    assert_eq!(git(&f.seat, &["ls-files", "odd"]), "");
    git(&f.seat, &["reset", "-q"]);

    put_file(&f.seat, name, "generated\n");
    let changes = [(Path::new(name), &b"generated\n"[..])];
    let (outcomes, _) = f.open().discard_captured(&changes).unwrap();
    assert_eq!(outcomes, [DiscardOutcome::Discarded]);
    assert_eq!(text(&f.seat, name).as_deref(), Some("committed\n"));
}

#[cfg(unix)]
#[test]
fn a_discard_reads_and_writes_nothing_through_a_linked_directory() {
    let f = Fixture::new();
    let away = LinkedAway::of(&f);
    let captured = b"dir/e one\ndir/e two\n";
    let changes = [(Path::new("dir/e"), &captured[..])];
    let (outcomes, _) = f.open().discard_captured(&changes).unwrap();
    assert_eq!(outcomes, [DiscardOutcome::ChangedSinceCapture]);
    away.assert_untouched(&f, "discard");
}

#[test]
fn a_kept_mark_is_the_one_asked_for() {
    let f = Fixture::new();
    put_file(&f.seat, "c", "c edited\n");
    f.move_with(|other| put_file(other, "a", "a moved\n"));
    let name = f.backup_of(&f.carry());
    let backups = f.open().store().view().unwrap().kept.backups;
    let kept = backups.iter().find(|b| b.name == name).unwrap();
    assert_eq!(kept.mark, Some(RestorePointMark::Carry));
}

/// The seat's `dir` moved out of the checkout, a link to it in its place.
#[cfg(unix)]
struct LinkedAway(PathBuf);

#[cfg(unix)]
impl LinkedAway {
    fn of(f: &Fixture) -> Self {
        let outside = f._root.path().join("outside");
        put_file(&outside, "e", "dir/e one\ndir/e two\n");
        let _ = std::fs::remove_dir_all(f.seat.join("dir"));
        std::os::unix::fs::symlink(&outside, f.seat.join("dir")).unwrap();
        Self(outside)
    }

    fn assert_untouched(&self, f: &Fixture, case: &str) {
        let held: Vec<_> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(held, ["e"], "{case}");
        let e = text(&self.0, "e");
        assert_eq!(e.as_deref(), Some("dir/e one\ndir/e two\n"), "{case}");
        assert_eq!(std::fs::read_link(f.seat.join("dir")).unwrap(), self.0);
    }
}

#[test]
fn a_checkout_behind_its_branch_names_what_stands_where_the_move_adds_files() {
    let f = Fixture::new();
    put_file(&f.seat, "docs", "mine\n");
    put_file(&f.seat, "todo/mine", "mine\n");
    put_file(&f.seat, "same", "added\n");
    f.move_with(|other| {
        put_file(other, "a", "a moved\n");
        put_file(other, "docs/x", "added\n");
        put_file(other, "free", "added\n");
        put_file(other, "same", "added\n");
        put_file(other, "todo", "added\n");
    });

    let standings = f.open().view().unwrap().path_standings(true).unwrap();

    let read: Vec<_> = standings
        .iter()
        .map(|s| (s.path.as_str(), s.file, s.in_the_way.join(" ")))
        .collect();
    let stale = Holds::LeftTip;
    assert_eq!(
        read,
        [
            ("a", stale, String::new()),
            ("docs/x", Holds::Other, "docs".to_owned()),
            ("free", stale, String::new()),
            ("same", Holds::Head, String::new()),
            ("todo", Holds::Other, "todo/mine".to_owned()),
        ]
    );
    let Why::EditsHeld(held) = why(f.onto_tip(EditsPolicy::Refuse).unwrap_err()) else {
        panic!("not held")
    };
    let held: Vec<_> = held.iter().map(|h| (h.path.as_str(), h.why)).collect();
    let way = HeldWhy::InTheWay;
    assert_eq!(held, [("docs", way), ("todo/mine", way)]);
    assert_eq!(text(&f.seat, "a").as_deref(), Some("a one\na two\n"));
}

fn in_the_way(refused: VcsError, path: &str, case: &str) {
    let Why::EditsHeld(held) = why(refused) else {
        panic!("{case}: not held")
    };
    let held: Vec<_> = held.iter().map(|h| (h.path.as_str(), h.why)).collect();
    assert_eq!(held, [(path, HeldWhy::InTheWay)], "{case}");
}

#[cfg(unix)]
#[test]
fn a_carry_and_a_set_aside_write_nothing_through_a_linked_directory() {
    for edits in [EditsPolicy::Carry, EditsPolicy::SetAside] {
        for (case, moved) in [
            ("changed", "dir/e moved\n"),
            ("added beside it", "dir/new"),
            ("deleted", ""),
        ] {
            let f = Fixture::new();
            put_file(&f.seat, "c", "c edited\n");
            let away = LinkedAway::of(&f);
            f.move_with(|other| match case {
                "changed" => put_file(other, "dir/e", moved),
                "added beside it" => put_file(other, moved, "new\n"),
                _ => std::fs::remove_file(other.join("dir/e")).unwrap(),
            });
            let case = format!("{edits:?}, {case}");
            let read = whole::now(&gix_at(&f.seat).unwrap()).unwrap().files;
            assert!(!read.contains_key("dir/e"), "{case}: read through the link");
            let before = f.status();
            let brought = f.onto_tip(edits);
            away.assert_untouched(&f, &case);
            match case.ends_with("deleted") {
                true => {
                    brought.unwrap();
                    assert_eq!(f.status(), " M c\n?? dir", "{case}");
                }
                false => {
                    let path = match (moved, edits) {
                        ("dir/new", EditsPolicy::SetAside) => "dir",
                        ("dir/new", _) => "dir/new",
                        _ => "dir/e",
                    };
                    in_the_way(brought.unwrap_err(), path, &case);
                    assert_eq!(f.status(), before, "{case}");
                    assert_eq!(text(&f.seat, "c").as_deref(), Some("c edited\n"));
                }
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn a_restore_writes_nothing_through_a_linked_directory() {
    for whole in [false, true] {
        for (case, edited) in [
            ("changed there", Some("dir/e edited\n")),
            ("deleted there", Some("dir/e edited\n")),
            ("deleted here", None),
        ] {
            let f = Fixture::new();
            match edited {
                Some(edited) => put_file(&f.seat, "dir/e", edited),
                None => std::fs::remove_file(f.seat.join("dir/e")).unwrap(),
            }
            f.move_with(|other| match case {
                "deleted there" => std::fs::remove_file(other.join("dir/e")).unwrap(),
                _ => put_file(other, "dir/e", "dir/e one\ndir/e two\nmoved\n"),
            });
            let name = f.backup_of(&f.onto_tip(EditsPolicy::SetAside).unwrap());
            let away = LinkedAway::of(&f);
            let case = format!("{case}, whole: {whole}");
            let what = match whole {
                true => BackupRestore::Whole,
                false => every(Version::Working, false, false),
            };
            let before = f.status();
            let checkout = f.open();
            let restored = checkout.restore_backup(&checkout.view().unwrap(), &name, what);
            away.assert_untouched(&f, &case);
            match edited {
                Some(_) => {
                    in_the_way(restored.unwrap_err(), "dir/e", &case);
                    assert_eq!(f.status(), before, "{case}");
                }
                None => assert!(restored.unwrap().left.is_empty(), "{case}"),
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn a_directory_linked_away_once_a_write_is_planned_is_written_through_by_none_of_it() {
    let f = Fixture::new();
    let repo = gix_at(&f.seat).unwrap();
    let from = whole::now(&repo).unwrap();
    put_file(&f.seat, "a", "wanted\n");
    put_file(&f.seat, "dir/e", "wanted\n");
    put_file(&f.seat, "dir/new", "wanted\n");
    let to = whole::now(&repo).unwrap();
    git(&f.seat, &["checkout", "-q", "."]);
    std::fs::remove_file(f.seat.join("dir/new")).unwrap();
    let away = LinkedAway::of(&f);
    let mut out = crate::git::shared::restore_backup::Wrote::default();
    whole::write(&f.seat, (&from, &to), &mut out, || Ok(())).unwrap();
    away.assert_untouched(&f, "written");
    assert_eq!(text(&f.seat, "a").as_deref(), Some("wanted\n"));
    let left: Vec<_> = out.left.iter().map(|(p, why)| (p.as_str(), *why)).collect();
    let since = LeftWhy::ChangedSince;
    assert_eq!(left, [("dir/e", since), ("dir/new", since)]);
    assert!(!out.wrote.contains("dir/new"));
}

fn standing(f: &Fixture) -> [String; 5] {
    let read = |path: &str| std::fs::read_to_string(f.seat.join(".git").join(path));
    [
        read("HEAD").unwrap(),
        read("rwv-record").unwrap_or_default(),
        git(&f.seat, &["ls-files", "-s"]),
        text(&f.seat, "a").unwrap(),
        text(&f.seat, "c").unwrap(),
    ]
}

/// What `jj rebase` of `commit`, run in the other checkout, does.
fn rebased_elsewhere(f: &Fixture, commit: &CommitId) {
    let base = git(&f.other, &["rev-parse", &format!("{}^{{tree}}", f.from)]);
    let root = git(&f.other, &["commit-tree", "-m", "another root", &base]);
    git(&f.other, &["update-ref", "refs/heads/root", &root]);
    drop(crate::jj::engine::Session::open(&f.other).unwrap());
    jj_command::rebase(&f.other, commit.as_str(), &root);
}

#[test]
fn a_held_carry_is_not_followed_where_jj_rebased_what_it_stands_on() {
    let f = Fixture::new();
    held(&f, |f| {
        f.move_with(|other| put_file(other, "c", "c moved too\n"));
    });
    let before = standing(&f);
    let stands_on = f.open().view().unwrap().on.commit().unwrap().clone();
    let old = f.tip();
    rebased_elsewhere(&f, &stands_on);
    assert_ne!(f.tip(), old, "the branch was rebased");
    drop(crate::jj::engine::Session::open(&f.seat).unwrap());
    let checkout = f.open();
    assert_eq!(standing(&f), before);
    let stopped = checkout.view().unwrap().stopped.unwrap();
    assert!(matches!(
        stopped.hold,
        Some(Hold::ConflictsBeforeMovingOn { .. })
    ));
    put_file(&f.seat, "a", "a resolved\na two\n");
    git(&f.seat, &["add", "a"]);
    let brought = resume(&f).unwrap();
    assert!(brought.view.stopped.is_none());
    assert_eq!(brought.view.on.commit(), Some(&f.tip()));
    assert_eq!(text(&f.seat, "a").as_deref(), Some("a resolved\na two\n"));
    assert_eq!(text(&f.seat, "c").as_deref(), Some("c moved too\n"));
}

#[test]
fn a_checkout_set_back_is_not_followed_where_jj_rebased_what_it_stands_on() {
    let f = Fixture::new();
    let (_, edit, moved) = CASES[2];
    edit(&f.seat);
    f.move_with(moved);
    let name = f.backup_of(&f.carry());
    f.restore(&name, BackupRestore::Whole);
    let before = standing(&f);
    rebased_elsewhere(&f, &f.from);
    drop(crate::jj::engine::Session::open(&f.seat).unwrap());
    let checkout = f.open();
    assert_eq!(standing(&f), before);
    let stopped = checkout.view().unwrap().stopped.unwrap();
    assert_eq!(stopped.hold, Some(Hold::SetBack));
}

#[cfg(unix)]
#[test]
fn a_write_that_fails_is_put_back_and_leaves_the_checkout_usable() {
    use std::os::unix::fs::PermissionsExt as _;
    for edits in [EditsPolicy::Carry, EditsPolicy::SetAside] {
        let f = Fixture::new();
        put_file(&f.seat, "c", "c edited\n");
        f.move_with(|other| {
            put_file(other, "a", "a moved\n");
            put_file(other, "dir/e", "dir/e moved\n");
        });
        let before = (standing(&f), f.status());
        let writable = |mode| {
            let to = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(f.seat.join("dir"), to).unwrap();
        };
        writable(0o555);
        for _ in 0..2 {
            let failed = f.onto_tip(edits).unwrap_err();
            assert!(!matches!(failed, VcsError::Refused { .. }), "{failed:?}");
            assert!(!f.seat.join(".git/rwv-store-writing").exists());
            assert_eq!((standing(&f), f.status()), before, "{edits:?}");
        }
        assert!(f.open().view().unwrap().stopped.is_none());
        writable(0o755);
        f.onto_tip(edits).unwrap();
        assert_eq!(text(&f.seat, "dir/e").as_deref(), Some("dir/e moved\n"));
        assert_eq!(text(&f.seat, "a").as_deref(), Some("a moved\n"));
    }
}

#[test]
fn a_clone_nothing_was_checked_out_in_gets_every_file_on_a_switch_and_loses_none_it_holds() {
    let f = Fixture::new();
    let tip = f.from.clone();
    let switch = |clone: &Path| {
        let checkout = JjVcs.open(clone).unwrap();
        let to = BringTo::Switch {
            branch: crate::vcs::FoundBranch::named(clone.join(".git"), "main", tip.clone().into()),
            departure: crate::alignment::Departure::granted(),
        };
        let plan = checkout.plan_bring(&checkout.view().unwrap(), to).unwrap();
        checkout.bring(plan, None)
    };
    let clone = |name: &str| {
        let at = f.other.with_file_name(name);
        let (from, to) = (f.seat.to_str().unwrap(), at.to_str().unwrap());
        git(&f.seat, &["clone", "-q", "--no-checkout", from, to]);
        at
    };

    let empty = clone("empty");
    switch(&empty).unwrap();
    assert_eq!(git(&empty, &["status", "--porcelain"]), "");
    assert_eq!(text(&empty, "dir/e"), text(&f.seat, "dir/e"));

    let holding = clone("holding");
    put_file(&holding, "a", "mine\n");
    in_the_way(
        switch(&holding).unwrap_err(),
        "a",
        "a file of the operator's",
    );
    assert_eq!(text(&holding, "a").unwrap(), "mine\n");
}
