use crate::git::git_command_in_test;
use crate::jj::write_tests::{killed_at, part, STEPS};
use crate::manifest::{Manifest, Role};
use crate::op_state::OpId;
use crate::vcs::{
    Checkout, CommitId, CommitWhat, Conclude, DerivedContentPolicy, Effect, Integrated,
    Integration, Outcome, RecordKey, Resumed, Rewrites, StoppedKind, Vcs as _, Why,
};
use jj_lib::repo::Repo as _;
use pollster::FutureExt as _;
use std::path::Path;

pub(super) fn git_out(dir: &Path, args: &[&str]) -> std::process::Output {
    git_command_in_test()
        .args(args)
        .current_dir(dir)
        .env("GIT_EDITOR", "true")
        .output()
        .unwrap()
}

pub(super) fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_out(dir, args);
    assert!(
        out.status.success(),
        "git {args:?}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

pub(super) fn id(dir: &Path, rev: &str) -> CommitId {
    CommitId::parse(&git(dir, &["rev-parse", rev])).unwrap()
}

pub(super) fn commit(dir: &Path, path: &str, text: &str, message: &str) -> CommitId {
    std::fs::write(dir.join(path), text).unwrap();
    git(dir, &["add", path]);
    git(
        dir,
        &[
            "commit",
            "-q",
            "--author=Ann <ann@example.com>",
            "--date=2001-02-03T04:05:06+0700",
            "-m",
            message,
        ],
    );
    id(dir, "HEAD")
}

/// `main` at a commit changing `a`, and `topic` with three commits: one apart
/// from it, one changing the same line of `a`, one apart again.
pub(super) struct Fixture {
    root: tempfile::TempDir,
    pub(super) start: CommitId,
    pub(super) apart: CommitId,
    pub(super) clashing: CommitId,
    pub(super) last: CommitId,
}

impl Fixture {
    pub(super) fn new() -> Self {
        let root = crate::tempdir().unwrap();
        let dir = root.path();
        git(dir, &["init", "-q", "-b", "main"]);
        crate::git::LineEndings::Verbatim.pin(dir);
        commit(dir, "a", "base\n", "base");
        git(dir, &["switch", "-q", "-c", "topic"]);
        let apart = commit(dir, "b", "b\n", "add b\n\nWhy b.");
        let clashing = commit(dir, "a", "topic\n", "change a");
        let last = commit(dir, "c", "c\n", "add c");
        git(dir, &["switch", "-q", "main"]);
        let start = commit(dir, "a", "main\n", "main changes a");
        Self {
            root,
            start,
            apart,
            clashing,
            last,
        }
    }

    pub(super) fn dir(&self) -> &Path {
        self.root.path()
    }

    fn open(&self) -> Checkout {
        crate::jj::JjVcs.open(self.dir()).unwrap()
    }

    fn copy(&self, commits: &[&CommitId], conclude: Conclude, key: &RecordKey) -> Integrated {
        let checkout = self.open();
        checkout
            .integrate(
                &checkout.view().unwrap(),
                Integration::Copy {
                    commits: commits.iter().map(|c| (*c).clone()).collect(),
                    mainline: None,
                    conclude,
                    key: key.clone(),
                },
            )
            .unwrap()
    }

    fn resume(&self) -> Integrated {
        let checkout = self.open();
        match checkout.resume(&checkout.view().unwrap()).unwrap() {
            Resumed::Integration(integrated) => integrated,
            other => panic!("{other:?}"),
        }
    }

    pub(super) fn resolve(&self, text: &str) {
        std::fs::write(self.dir().join("a"), text).unwrap();
        git(self.dir(), &["add", "a"]);
    }

    fn rewrites(&self, key: &RecordKey) -> Rewrites {
        match self.open().store().record(key).unwrap().unwrap().done {
            Some(Outcome::Integrated { tip, rewrites, .. }) => {
                assert_eq!(tip, id(self.dir(), "main"));
                rewrites
            }
            other => panic!("{other:?}"),
        }
    }
}

pub(super) fn key() -> RecordKey {
    RecordKey::Op {
        op: OpId::new_now(),
        n: 1,
    }
}

fn change_of(dir: &Path, commit: &CommitId) -> String {
    let raw = git(dir, &["cat-file", "commit", commit.as_str()]);
    raw.lines()
        .find_map(|line| line.strip_prefix("change-id "))
        .unwrap_or_else(|| panic!("{raw}"))
        .to_owned()
}

fn show(dir: &Path, format: &str, rev: &str) -> String {
    git(dir, &["log", "-1", &format!("--format={format}"), rev])
}

fn clean(dir: &Path) {
    assert_eq!(git(dir, &["status", "--porcelain"]), "");
    for left in ["CHERRY_PICK_HEAD", "sequencer", "MERGE_MSG"] {
        assert!(!dir.join(".git").join(left).exists(), "{left} is left");
    }
}

#[test]
fn a_copy_is_a_second_change_and_a_replay_the_same_one() {
    let f = Fixture::new();
    let d = f.dir();
    let first = key();
    assert!(matches!(
        f.copy(&[&f.apart], Conclude::ByVcs, &first),
        Integrated::Done { .. }
    ));
    let copy = id(d, "main");

    git(d, &["switch", "-q", "-c", "replayed", copy.as_str()]);
    let checkout = f.open();
    let done = checkout
        .integrate(
            &checkout.view().unwrap(),
            Integration::Replay {
                onto: id(d, "main~2"),
                from: id(d, "main~1"),
                derived: DerivedContentPolicy::keep_target_side(),
                key: key(),
            },
        )
        .unwrap();
    assert!(matches!(done, Integrated::Done { .. }), "{done:?}");
    let replayed = id(d, "replayed");
    assert_ne!(replayed, copy);
    assert_eq!(change_of(d, &replayed), change_of(d, &copy));

    git(d, &["switch", "-q", "-c", "again", "main~1"]);
    let checkout = f.open();
    checkout
        .integrate(
            &checkout.view().unwrap(),
            Integration::Copy {
                commits: vec![copy.clone()],
                mainline: None,
                conclude: Conclude::ByVcs,
                key: key(),
            },
        )
        .unwrap();
    assert_ne!(change_of(d, &id(d, "again")), change_of(d, &copy));
}

#[test]
fn a_copy_keeps_the_author_and_the_message_and_names_its_source() {
    let f = Fixture::new();
    let d = f.dir();
    let k = key();
    f.copy(&[&f.apart, &f.last], Conclude::ByVcs, &k);
    for (copy, source) in [("main~1", &f.apart), ("main", &f.last)] {
        assert_eq!(
            show(d, "%an <%ae> %ad", copy),
            show(d, "%an <%ae> %ad", source.as_str())
        );
        assert_eq!(
            show(d, "%B", copy),
            format!(
                "{}\n\n(cherry picked from commit {source})",
                show(d, "%B", source.as_str())
            )
        );
    }
    let rewrites = f.rewrites(&k);
    assert_eq!(
        rewrites.map,
        [
            (f.apart.clone(), Some(id(d, "main~1"))),
            (f.last.clone(), Some(id(d, "main")))
        ]
    );
    assert!(rewrites.complete);
    clean(d);
}

#[test]
fn a_source_joins_the_trailers_a_message_ends_in() {
    let source = CommitId::parse(&"a".repeat(40)).unwrap();
    let line = format!("(cherry picked from commit {source})\n");
    for (message, before) in [
        ("s", "s\n\n"),
        ("s\n\nbody\n", "s\n\nbody\n\n"),
        ("s\n\nReviewed-by: Bo\n", "s\n\nReviewed-by: Bo\n"),
        ("fix: s\n", "fix: s\n\n"),
        ("", ""),
    ] {
        assert_eq!(
            super::copied_message(message, &source),
            format!("{before}{line}")
        );
    }
}

#[test]
fn a_copy_that_changes_nothing_is_dropped() {
    let f = Fixture::new();
    let d = f.dir();
    commit(d, "b", "b\n", "b by hand");
    let k = key();
    f.copy(&[&f.apart, &f.last], Conclude::ByVcs, &k);
    assert_eq!(git(d, &["rev-list", "--count", "main"]), "4");
    let rewrites = f.rewrites(&k);
    assert_eq!(
        rewrites.map,
        [
            (f.apart.clone(), None),
            (f.last.clone(), Some(id(d, "main")))
        ]
    );
    assert!(rewrites.complete);
}

#[test]
fn a_merge_is_copied_against_the_parent_named_and_refused_without_one() {
    let f = Fixture::new();
    let d = f.dir();
    git(d, &["switch", "-q", "-c", "side", "topic~2"]);
    git(d, &["merge", "-q", "--no-ff", "-m", "merged", "topic"]);
    let merge = id(d, "side");
    git(d, &["switch", "-q", "-c", "onto", "main~1"]);
    let checkout = f.open();
    let how = |mainline| Integration::Copy {
        commits: vec![merge.clone()],
        mainline,
        conclude: Conclude::ByVcs,
        key: key(),
    };
    let seen = checkout.view().unwrap();
    assert!(checkout.integrate(&seen, how(None)).is_err());
    assert!(checkout.integrate(&seen, how(Some(3))).is_err());
    assert_eq!(id(d, "onto"), id(d, "main~1"));
    checkout.integrate(&seen, how(Some(1))).unwrap();
    assert_eq!(
        git(d, &["diff", "--name-only", "onto~1", "onto"]),
        "a\nc",
        "what the merge changed against its first parent"
    );
}

fn stopped(f: &Fixture, k: &RecordKey) -> Effect {
    let before = f.start.clone();
    let stopped = f.copy(&[&f.apart, &f.clashing, &f.last], Conclude::ByVcs, k);
    let Integrated::Stopped {
        view,
        effect,
        conflicts,
        ..
    } = stopped
    else {
        panic!("{stopped:?}")
    };
    assert_eq!(id(f.dir(), "main~1"), before, "the first copy landed");
    assert_eq!(view.stopped.as_ref().unwrap().kind, StoppedKind::Copy);
    assert_eq!(view.stopped.as_ref().unwrap().record.as_ref(), Some(k));
    let [conflict] = &conflicts[..] else {
        panic!("{conflicts:?}")
    };
    assert_eq!(conflict.yours.as_deref(), Some(&b"main\n"[..]));
    assert_eq!(conflict.incoming.as_deref(), Some(&b"topic\n"[..]));
    assert_eq!(git(f.dir(), &["status", "--porcelain"]), "UU a");
    effect
}

fn all_three_copied(f: &Fixture, k: &RecordKey) {
    let d = f.dir();
    let rewrites = f.rewrites(k);
    assert_eq!(
        rewrites.map,
        [
            (f.apart.clone(), Some(id(d, "main~2"))),
            (f.clashing.clone(), Some(id(d, "main~1"))),
            (f.last.clone(), Some(id(d, "main"))),
        ]
    );
    assert!(rewrites.complete, "{rewrites:?}");
    assert_eq!(git(d, &["show", "main:a"]), "both");
    assert_eq!(
        show(d, "%an%n%B", "main~1"),
        format!(
            "Ann\nchange a\n\n(cherry picked from commit {})",
            f.clashing
        )
    );
    clean(d);
}

#[test]
fn a_stopped_copy_reports_the_copies_the_branch_took() {
    let f = Fixture::new();
    let effect = stopped(&f, &key());
    let Effect::Branch { from, to, .. } = effect else {
        panic!("{effect:?}")
    };
    assert_eq!(from.as_ref(), Some(&f.start));
    assert_eq!(to, Some(id(f.dir(), "main")));
}

#[test]
fn a_stopped_copy_is_resumed_once_resolved() {
    let f = Fixture::new();
    let k = key();
    stopped(&f, &k);
    assert!(matches!(f.resume(), Integrated::Stopped { .. }));
    f.resolve("both\n");
    assert!(matches!(f.resume(), Integrated::Done { .. }));
    all_three_copied(&f, &k);
}

#[test]
fn git_continues_a_stopped_copy() {
    let f = Fixture::new();
    let k = key();
    stopped(&f, &k);
    f.resolve("both\n");
    git(f.dir(), &["cherry-pick", "--continue"]);
    all_three_copied(&f, &k);
    assert!(f.open().view().unwrap().stopped.is_none());
}

#[test]
fn a_copy_the_operator_committed_with_git_is_resumed_after_it() {
    let f = Fixture::new();
    let k = key();
    stopped(&f, &k);
    f.resolve("both\n");
    git(f.dir(), &["commit", "-q"]);
    assert!(matches!(f.resume(), Integrated::Done { .. }));
    all_three_copied(&f, &k);
}

#[test]
fn a_copy_whose_branch_somebody_moved_is_not_resumed_with_or_without_a_log() {
    for has_log in [true, false] {
        let f = Fixture::new();
        let d = f.dir();
        stopped(&f, &key());
        let other = d.join(".git/other");
        let other_dir = other.to_str().unwrap();
        git(d, &["worktree", "add", "-q", "--detach", other_dir, "main"]);
        let theirs = commit(&other, "theirs", "theirs\n", "another's");
        git(&other, &["update-ref", "refs/heads/main", theirs.as_str()]);
        if !has_log {
            std::fs::write(d.join(".git/logs/HEAD"), "").unwrap();
        }
        f.resolve("both\n");
        let checkout = f.open();
        let refused = checkout.resume(&checkout.view().unwrap()).unwrap_err();
        assert_eq!(refused.why(), Some(&Why::Moved), "log: {has_log}");
        assert_eq!(id(d, "main"), theirs, "log: {has_log}");
    }
}

#[test]
fn a_copy_git_went_on_with_to_a_second_stop_is_resumed_without_a_log() {
    let f = Fixture::new();
    let d = f.dir();
    git(d, &["switch", "-q", "topic"]);
    let again = commit(d, "a", "topic again\n", "change a again");
    git(d, &["switch", "-q", "main"]);
    git(d, &["config", "core.logAllRefUpdates", "false"]);
    std::fs::remove_dir_all(d.join(".git/logs")).unwrap();
    let stopped = f.copy(&[&f.clashing, &again], Conclude::ByVcs, &key());
    assert!(matches!(stopped, Integrated::Stopped { .. }));
    f.resolve("both\n");
    assert!(!git_out(d, &["cherry-pick", "--continue"]).status.success());
    f.resolve("both again\n");
    assert!(matches!(f.resume(), Integrated::Done { .. }));
    assert_eq!(git(d, &["show", "main~1:a"]), "both");
    assert_eq!(git(d, &["show", "main:a"]), "both again");
}

#[test]
fn git_aborts_a_stopped_copy() {
    let f = Fixture::new();
    stopped(&f, &key());
    git(f.dir(), &["cherry-pick", "--abort"]);
    assert_eq!(id(f.dir(), "main"), f.start);
    clean(f.dir());
    let view = f.open().view().unwrap();
    assert!(view.stopped.is_none());
    let k = key();
    f.copy(&[&f.apart], Conclude::ByVcs, &k);
    assert_eq!(f.rewrites(&k).map.len(), 1);
}

#[test]
fn git_continues_and_aborts_a_stopped_copy_of_one_commit() {
    for end in ["--continue", "--abort"] {
        let f = Fixture::new();
        let k = key();
        assert!(matches!(
            f.copy(&[&f.clashing], Conclude::ByVcs, &k),
            Integrated::Stopped { .. }
        ));
        if end == "--continue" {
            f.resolve("both\n");
        }
        git(f.dir(), &["cherry-pick", end]);
        clean(f.dir());
        match end {
            "--continue" => {
                assert_eq!(
                    f.rewrites(&k).map,
                    [(f.clashing.clone(), Some(id(f.dir(), "main")))]
                );
                assert_eq!(show(f.dir(), "%an", "main"), "Ann");
            }
            _ => assert_eq!(id(f.dir(), "main"), f.start),
        }
    }
}

#[test]
fn a_copy_core_concludes_stands_composed_and_takes_its_message() {
    let f = Fixture::new();
    let d = f.dir();
    let k = key();
    let composed = f.copy(&[&f.apart], Conclude::ByCore, &k);
    assert!(matches!(composed, Integrated::Composed { .. }));
    assert_eq!(id(d, "main"), f.start);
    assert_eq!(git(d, &["status", "--porcelain"]), "A  b");
    assert!(matches!(f.resume(), Integrated::Composed { .. }));
    let checkout = f.open();
    let made = checkout
        .commit(
            &checkout.view().unwrap(),
            CommitWhat::Composed,
            "said by core",
            &[],
            Some(&k),
        )
        .unwrap();
    assert_eq!(made.id, Some(id(d, "main")));
    assert_eq!(show(d, "%B", "main"), "said by core");
    assert_eq!(id(d, "main~1"), f.start);
    assert_eq!(f.rewrites(&k).map, [(f.apart.clone(), made.id)]);
    clean(d);
}

#[test]
fn a_copy_core_concludes_holding_no_change_makes_no_commit() {
    let f = Fixture::new();
    let d = f.dir();
    let k = key();
    f.copy(&[&f.clashing], Conclude::ByCore, &k);
    f.resolve("main\n");
    let checkout = f.open();
    let made = checkout
        .commit(
            &checkout.view().unwrap(),
            CommitWhat::Composed,
            "nothing",
            &[],
            Some(&k),
        )
        .unwrap();
    assert_eq!(made.id, None);
    assert_eq!(id(d, "main"), f.start);
    assert_eq!(f.rewrites(&k).map, [(f.clashing.clone(), None)]);
    clean(d);
}

#[test]
fn abort_takes_back_the_copies_a_stop_left_on_the_branch() {
    use crate::op_state::SavepointKey;
    use crate::vcs::{RestoreConsent, RestoreTarget, RestoreWhat, SavepointFiling};
    let f = Fixture::new();
    let d = f.dir();
    let checkout = f.open();
    let seen = checkout.view().unwrap();
    let op = OpId::new_now();
    let saved: SavepointKey = op.to_string().parse().unwrap();
    checkout
        .store()
        .file_savepoints(
            &saved,
            &[SavepointFiling::Checkout {
                dir: d.to_path_buf(),
                on: seen.on.clone(),
                standing: seen.standing.clone(),
            }],
        )
        .unwrap();
    let k = RecordKey::Op { op, n: 1 };
    stopped(&f, &k);
    let checkout = f.open();
    let target = RestoreTarget {
        what: RestoreWhat::Checkout {
            seen: Box::new(checkout.view().unwrap()),
            checkout: checkout.clone(),
            left: None,
        },
        key: saved,
        wrote: Vec::new(),
        own_stop: Some(k),
    };
    let plan = checkout.store().plan_restore(vec![target]).unwrap();
    checkout
        .store()
        .restore(plan, &RestoreConsent::default())
        .unwrap();
    assert_eq!(id(d, "main"), f.start);
    clean(d);
}

/// Abort an operation that found the checkout on `main` and did `began`, once
/// `meanwhile` is done by hand: the line planned for the checkout.
fn abort_after(
    f: &Fixture,
    began: impl FnOnce(&RecordKey) -> Option<RecordKey>,
    meanwhile: impl FnOnce(&Path),
) -> crate::vcs::RestoreLine {
    use crate::op_state::SavepointKey;
    use crate::vcs::{RestoreConsent, RestoreTarget, RestoreWhat, SavepointFiling};
    let checkout = f.open();
    let seen = checkout.view().unwrap();
    let op = OpId::new_now();
    let saved: SavepointKey = op.to_string().parse().unwrap();
    let filing = SavepointFiling::checkout(f.dir(), &seen);
    checkout.store().file_savepoints(&saved, &[filing]).unwrap();
    let own_stop = began(&RecordKey::Op { op, n: 1 });
    let wrote = vec![id(f.dir(), "main")];
    meanwhile(f.dir());
    let checkout = f.open();
    let target = RestoreTarget {
        what: RestoreWhat::Checkout {
            seen: Box::new(checkout.view().unwrap()),
            checkout: checkout.clone(),
            left: None,
        },
        key: saved,
        wrote,
        own_stop,
    };
    let plan = checkout.store().plan_restore(vec![target]).unwrap();
    let line = plan.lines[0].1.clone();
    checkout
        .store()
        .restore(plan, &RestoreConsent::default())
        .unwrap();
    line
}

#[test]
fn abort_makes_a_branch_that_is_gone_again() {
    use crate::vcs::RestoreLine;
    let gone = |d: &Path| drop(git(d, &["update-ref", "-d", "refs/heads/main"]));
    for stops in [true, false] {
        let f = Fixture::new();
        let line = abort_after(
            &f,
            |k| {
                if stops {
                    stopped(&f, k);
                    return Some(k.clone());
                }
                f.copy(&[&f.apart], Conclude::ByVcs, k);
                None
            },
            gone,
        );
        let line = match line {
            RestoreLine::Cancel { then, .. } if stops => *then,
            line => line,
        };
        assert_eq!(
            line,
            RestoreLine::MoveBack {
                from: None,
                to: f.start.clone()
            },
            "stops: {stops}"
        );
        assert_eq!(id(f.dir(), "main"), f.start, "stops: {stops}");
        assert_eq!(git(f.dir(), &["symbolic-ref", "HEAD"]), "refs/heads/main");
        clean(f.dir());
    }
}

#[test]
fn abort_leaves_a_branch_made_again_elsewhere() {
    use crate::vcs::RestoreLine;
    let f = Fixture::new();
    let line = abort_after(
        &f,
        |k| {
            stopped(&f, k);
            Some(k.clone())
        },
        |d| {
            git(d, &["update-ref", "-d", "refs/heads/main"]);
            git(d, &["update-ref", "refs/heads/main", f.last.as_str()]);
        },
    );
    let RestoreLine::Cancel { then, .. } = line else {
        panic!("{line:?}")
    };
    let at = Some(f.last.clone());
    assert_eq!(*then, RestoreLine::Foreign { at });
    assert_eq!(id(f.dir(), "main"), f.last);
    clean(f.dir());
}

#[cfg(not(windows))]
#[test]
fn a_copy_whose_merge_driver_fails_stops_as_a_conflict() {
    let f = Fixture::new();
    let k = key();
    git(f.dir(), &["config", "merge.broken.driver", "exit 1"]);
    let attributes = f.dir().join(".git/info/attributes");
    std::fs::write(attributes, "* merge=broken\n").unwrap();
    stopped(&f, &k);
}

/// An entry for each of `names`, whose lines read alike but for its name.
fn entries(names: &[&str]) -> String {
    let entry = |name: &&str| {
        let (name, role) = match name.strip_suffix(" fork") {
            Some(name) => (name, Role::Fork),
            None => (*name, Role::Owned),
        };
        format!("\n[{name}]\ntype = git\nurl = {name}\nbranch = main\nrole = {role}\n")
    };
    names.iter().map(entry).collect()
}

/// The entry changed on one side is gone on the other, beside one that reads
/// alike.
#[test]
fn a_change_of_an_entry_main_took_out_stops_whatever_diff_git_is_set_to() {
    let f = Fixture::new();
    let d = f.dir();
    commit(d, "list", &entries(&["app", "docs"]), "list");
    git(d, &["branch", "side"]);
    commit(d, "list", &entries(&["docs", "lib"]), "lib for app");
    git(d, &["switch", "-q", "side"]);
    let side = commit(d, "list", &entries(&["app fork", "docs"]), "fork app");
    git(d, &["switch", "-q", "main"]);
    for algorithm in ["histogram", "myers"] {
        git(d, &["config", "diff.algorithm", algorithm]);
        match f.copy(&[&side], Conclude::ByVcs, &key()) {
            Integrated::Stopped { conflicts, .. } => assert_eq!(conflicts[0].path, "list"),
            other => panic!("{algorithm}: {other:?}"),
        }
        git(d, &["cherry-pick", "--abort"]);
    }
}

/// `merge=union` never stops, so a change laid on the wrong lines is not seen.
#[test]
fn a_union_of_entries_that_read_alike_is_the_one_git_makes() {
    let f = Fixture::new();
    let d = f.dir();
    commit(d, ".gitattributes", "list merge=union\n", "union");
    commit(d, "list", &entries(&["app", "docs"]), "list");
    git(d, &["branch", "side"]);
    let start = commit(d, "list", &entries(&["docs", "lib"]), "lib for app");
    git(d, &["switch", "-q", "side"]);
    let side = commit(d, "list", &entries(&["app fork", "docs"]), "fork app");
    git(d, &["switch", "-q", "main"]);

    let list = || std::fs::read_to_string(d.join("list")).unwrap();
    git(
        d,
        &[
            "cherry-pick",
            "-X",
            "diff-algorithm=histogram",
            side.as_str(),
        ],
    );
    let gits = list();
    for configured in [None, Some("myers")] {
        git(d, &["reset", "-q", "--hard", start.as_str()]);
        if let Some(algorithm) = configured {
            git(d, &["config", "diff.algorithm", algorithm]);
        }
        let copied = f.copy(&[&side], Conclude::ByVcs, &key());
        assert!(matches!(copied, Integrated::Done { .. }), "{copied:?}");
        assert_eq!(list(), gits, "{configured:?}");
    }
}

/// `side` and `main` each took the other's first commit in, so they have two
/// merge bases, and only one of them holds the setting `main` took back.
fn assert_stays_out_beside_a_conflict(path: &str) {
    let tmp = crate::tempdir().unwrap();
    let d = tmp.path();
    let entry = |name: &str, more: &str| {
        format!(
            "\n[repositories.\"x/{name}\"]\ntype = \"git\"\nurl = \"https://x.org/{name}.git\"\n\
             branch = \"main\"\nrole = \"owned\"\n{more}"
        )
    };
    let of = |app: &str, lib: &str| {
        let head = "history = \"linear\"\n\n[repositories]\n".to_owned();
        head + &entry("app", app) + &entry("docs", "") + &entry("lib", lib)
    };
    let (set, merge) = ("recurse-submodules = false\n", "history = \"merge\"\n");
    git(d, &["init", "-q", "-b", "main"]);
    commit(d, path, &of("", ""), "base");
    git(d, &["switch", "-q", "-c", "side"]);
    let theirs = commit(d, path, &of("", set), "set");
    git(d, &["switch", "-q", "main"]);
    let ours = commit(d, path, &of(merge, ""), "app");
    git(d, &["merge", "-q", "--no-edit", theirs.as_str()]);
    commit(d, path, &of(merge, ""), "take it back");
    commit(d, "f", "main\n", "f");
    git(d, &["switch", "-q", "side"]);
    git(d, &["merge", "-q", "--no-edit", ours.as_str()]);
    commit(d, "f", "side\n", "f");
    assert_eq!(
        git(d, &["merge-base", "--all", "main", "side"])
            .lines()
            .count(),
        2
    );

    let session = crate::jj::engine::Session::open(d).unwrap();
    let derived = DerivedContentPolicy::vcs_default();
    for (onto, from) in [("main", "side"), ("side", "main")] {
        let made = super::merged_tree(&session, &id(d, onto), &id(d, from), &derived).unwrap();
        let stop = made.stop.unwrap();
        assert_eq!(stop.stages.keys().collect::<Vec<_>>(), ["f"]);
        let held = git(d, &["show", &format!("{}:{path}", stop.tree)]);
        assert_eq!(held, of(merge, "").trim(), "{from} into {onto}");
    }
}

#[test]
fn a_member_setting_taken_back_after_both_had_it_stays_out_beside_a_conflict() {
    assert_stays_out_beside_a_conflict(Manifest::FILE_NAME);
}

#[test]
fn a_line_taken_back_after_both_had_it_stays_out_beside_a_conflict() {
    assert_stays_out_beside_a_conflict("list");
}

#[cfg(unix)]
#[test]
fn an_abort_removes_nothing_through_a_link_the_operation_put_for_a_directory() {
    use crate::op_state::SavepointKey;
    use crate::vcs::{RestoreConsent, RestoreTarget, RestoreWhat, SavepointFiling};
    let root = crate::tempdir().unwrap();
    let (d, outside) = (root.path().join("seat"), root.path().join("outside"));
    std::fs::create_dir_all(d.join("dir")).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("e"), "outside\n").unwrap();
    git(&d, &["init", "-q", "-b", "main"]);
    crate::git::LineEndings::Verbatim.pin(&d);
    let start = commit(&d, "dir/e", "e\n", "a directory");
    let checkout = crate::jj::JjVcs.open(&d).unwrap();
    let seen = checkout.view().unwrap();
    let saved: SavepointKey = OpId::new_now().to_string().parse().unwrap();
    let filing = SavepointFiling::Checkout {
        dir: d.clone(),
        on: seen.on.clone(),
        standing: seen.standing.clone(),
    };
    checkout.store().file_savepoints(&saved, &[filing]).unwrap();
    std::fs::remove_dir_all(d.join("dir")).unwrap();
    std::os::unix::fs::symlink(&outside, d.join("dir")).unwrap();
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-qm", "a link"]);
    let checkout = crate::jj::JjVcs.open(&d).unwrap();
    let target = RestoreTarget {
        what: RestoreWhat::Checkout {
            seen: Box::new(checkout.view().unwrap()),
            checkout: checkout.clone(),
            left: None,
        },
        key: saved,
        wrote: vec![id(&d, "HEAD")],
        own_stop: None,
    };
    let plan = checkout.store().plan_restore(vec![target]).unwrap();
    checkout
        .store()
        .restore(plan, &RestoreConsent::default())
        .unwrap();
    let e = std::fs::read_to_string(outside.join("e")).unwrap();
    assert_eq!(e, "outside\n");
    assert_eq!(id(&d, "main"), start);
    assert_eq!(std::fs::read_to_string(d.join("dir/e")).unwrap(), "e\n");
    assert!(!d.join("dir").is_symlink());
}

/// `topic` with two commits that each change the line `main` changed, and one
/// apart, being replayed onto `main`: it stops on each of the two.
struct TwoStops {
    root: tempfile::TempDir,
    start: CommitId,
    onto: CommitId,
    key: RecordKey,
    saved: crate::op_state::SavepointKey,
}

impl TwoStops {
    fn new() -> Self {
        use crate::vcs::SavepointFiling;
        let root = crate::tempdir().unwrap();
        let d = root.path();
        git(d, &["init", "-q", "-b", "main"]);
        commit(d, "a", "base\n", "base");
        git(d, &["switch", "-q", "-c", "topic"]);
        commit(d, "a", "one\n", "one");
        commit(d, "a", "two\n", "two");
        let start = commit(d, "c", "c\n", "apart");
        git(d, &["switch", "-q", "main"]);
        let onto = commit(d, "a", "main\n", "main changes a");
        git(d, &["switch", "-q", "topic"]);
        let checkout = crate::jj::JjVcs.open(d).unwrap();
        let seen = checkout.view().unwrap();
        let saved = OpId::new_now().to_string().parse().unwrap();
        let filing = SavepointFiling::Checkout {
            dir: d.to_path_buf(),
            on: seen.on.clone(),
            standing: seen.standing.clone(),
        };
        checkout.store().file_savepoints(&saved, &[filing]).unwrap();
        let key = key();
        let replay = Integration::Replay {
            onto: onto.clone(),
            from: id(d, "main~1"),
            derived: DerivedContentPolicy::keep_target_side(),
            key: key.clone(),
        };
        let stopped = checkout.integrate(&seen, replay).unwrap();
        assert!(matches!(stopped, Integrated::Stopped { .. }), "{stopped:?}");
        Self {
            root,
            start,
            onto,
            key,
            saved,
        }
    }

    fn resolve(&self, text: &str) {
        std::fs::write(self.root.path().join("a"), text).unwrap();
        git(self.root.path(), &["add", "a"]);
    }

    fn resume(&self) -> Integrated {
        go_on(self.root.path())
    }

    /// The rebase killed at `step` once its first stop is resolved.
    fn killed(&self, test: &str, step: &str) {
        self.resolve("main, one\n");
        let part = serde_json::json!(self.root.path());
        killed_at(step, &format!("jj::integrate::tests::{test}"), &part);
        let view = crate::jj::JjVcs
            .open(self.root.path())
            .unwrap()
            .view()
            .unwrap();
        let stopped = view.stopped.unwrap_or_else(|| panic!("no rebase, {step}"));
        assert_eq!(stopped.kind, StoppedKind::Replay, "{step}");
        assert_eq!(stopped.record.as_ref(), Some(&self.key), "{step}");
        assert_eq!(id(self.root.path(), "topic"), self.start, "{step}");
    }
}

fn go_on(dir: &Path) -> Integrated {
    let checkout = crate::jj::JjVcs.open(dir).unwrap();
    match checkout.resume(&checkout.view().unwrap()).unwrap() {
        Resumed::Integration(integrated) => integrated,
        other => panic!("{other:?}"),
    }
}

/// Each step of the two writes a resumed replay makes: the resolution taken in,
/// and the stop after it.
fn steps_of_a_second_stop() -> impl Iterator<Item = String> {
    let steps = STEPS.map(|(step, _)| step);
    (1..=2).flat_map(move |write| steps.map(|step| format!("{step}#{write}")))
}

#[test]
fn a_replay_killed_on_its_way_to_a_second_stop_goes_on() {
    if let Some(dir) = part() {
        go_on(Path::new(dir.as_str().unwrap()));
        return;
    }
    for step in steps_of_a_second_stop() {
        let f = TwoStops::new();
        f.killed("a_replay_killed_on_its_way_to_a_second_stop_goes_on", &step);
        let d = f.root.path();
        if git(d, &["diff", "--name-only", "--diff-filter=U"]).is_empty() {
            assert_eq!(std::fs::read_to_string(d.join("a")).unwrap(), "main, one\n");
            assert!(matches!(f.resume(), Integrated::Stopped { .. }), "{step}");
        }
        f.resolve("main, one, two\n");
        let done = f.resume();
        assert!(matches!(done, Integrated::Done { .. }), "{step}: {done:?}");
        assert_eq!(git(d, &["symbolic-ref", "HEAD"]), "refs/heads/topic");
        assert_eq!(id(d, "topic~3"), f.onto, "{step}");
        assert_eq!(git(d, &["show", "topic~2:a"]), "main, one", "{step}");
        assert_eq!(git(d, &["show", "topic:a"]), "main, one, two", "{step}");
        assert_eq!(git(d, &["status", "--porcelain"]), "", "{step}");
    }
}

#[test]
fn a_replay_killed_on_its_way_to_a_second_stop_is_aborted() {
    use crate::vcs::{RestoreConsent, RestoreTarget, RestoreWhat};
    if let Some(dir) = part() {
        go_on(Path::new(dir.as_str().unwrap()));
        return;
    }
    for step in steps_of_a_second_stop() {
        let f = TwoStops::new();
        f.killed(
            "a_replay_killed_on_its_way_to_a_second_stop_is_aborted",
            &step,
        );
        let d = f.root.path();
        let checkout = crate::jj::JjVcs.open(d).unwrap();
        let target = RestoreTarget {
            what: RestoreWhat::Checkout {
                seen: Box::new(checkout.view().unwrap()),
                checkout: checkout.clone(),
                left: None,
            },
            key: f.saved.clone(),
            wrote: Vec::new(),
            own_stop: Some(f.key.clone()),
        };
        let store = checkout.store();
        let plan = store.plan_restore(vec![target]).unwrap();
        store.restore(plan, &RestoreConsent::default()).unwrap();
        assert_eq!(git(d, &["symbolic-ref", "HEAD"]), "refs/heads/topic");
        assert_eq!(id(d, "topic"), f.start, "{step}");
        assert_eq!(git(d, &["status", "--porcelain"]), "", "{step}");
        assert!(!d.join(".git/rebase-merge").exists(), "{step}");
    }
}

fn merge_topic(dir: &Path) {
    let checkout = crate::jj::JjVcs.open(dir).unwrap();
    let merge = Integration::Merge {
        with: id(dir, "topic"),
        order: crate::vcs::MergeOrder::HeadFirst,
        message: "m".to_owned(),
        notes: Vec::new(),
        derived: DerivedContentPolicy::vcs_default(),
        conclude: Conclude::ByVcs,
        key: key(),
    };
    checkout
        .integrate(&checkout.view().unwrap(), merge)
        .unwrap();
}

#[test]
fn an_edit_to_an_ignored_file_a_killed_merge_brought_is_kept_where_the_merge_is_put_back() {
    use crate::vcs::{BackupRead, BackupReading, BackupVersion};
    if let Some(dir) = part() {
        return merge_topic(Path::new(dir.as_str().unwrap()));
    }
    let f = Fixture::new();
    let d = f.dir();
    git(d, &["switch", "-q", "topic"]);
    commit(d, "made.log", "made\n", "add a log");
    git(d, &["switch", "-q", "main"]);
    std::fs::write(d.join(".git/info/exclude"), "*.log\n").unwrap();
    let test =
        "an_edit_to_an_ignored_file_a_killed_merge_brought_is_kept_where_the_merge_is_put_back";
    killed_at(
        "store-files",
        &format!("jj::integrate::tests::{test}"),
        &serde_json::json!(d),
    );
    assert_eq!(
        std::fs::read_to_string(d.join("made.log")).unwrap(),
        "made\n"
    );
    std::fs::write(d.join("made.log"), "typed since\n").unwrap();

    let checkout = f.open();
    let seen = checkout.view().unwrap();
    assert!(seen.stopped.is_none(), "{seen:?}");
    assert!(!d.join("made.log").exists());
    assert_eq!(git(d, &["status", "--porcelain"]), "");
    let kept = checkout.store().view().unwrap().kept.backups;
    let read = BackupRead::Version {
        path: "made.log".to_owned(),
        version: BackupVersion::Working,
    };
    let [kept] = kept.as_slice() else {
        panic!("{kept:?}");
    };
    let held = checkout.read_backup(&seen, &kept.name, read).unwrap();
    assert_eq!(held, BackupReading::Bytes(Some(b"typed since\n".to_vec())));
}

#[test]
fn a_stop_whose_record_is_cut_short_does_not_read_as_standing_free() {
    let f = Fixture::new();
    let k = key();
    stopped(&f, &k);
    let at = f.dir().join(".git/rwv-jj-integration");
    let whole = std::fs::read(&at).unwrap();
    std::fs::write(&at, &whole[..whole.len() / 2]).unwrap();
    let before = git(f.dir(), &["status", "--porcelain"]);
    let checkout = crate::jj::JjVcs.open(f.dir()).unwrap();
    let said = format!("{:#}", checkout.view().unwrap_err());
    assert!(said.contains("rwv-jj-integration"), "{said}");
    assert_eq!(git(f.dir(), &["status", "--porcelain"]), before);

    std::fs::write(&at, &whole).unwrap();
    let seen = checkout.view().unwrap();
    std::fs::write(&at, "").unwrap();
    let said = format!("{:#}", checkout.resume(&seen).unwrap_err());
    assert!(said.contains("rwv-jj-integration"), "{said}");

    git(f.dir(), &["cherry-pick", "--abort"]);
    assert!(checkout.view().unwrap().stopped.is_none());
    let checkout = crate::jj::JjVcs.open(f.dir()).unwrap();
    assert!(checkout.view().unwrap().stopped.is_none());
}

/// `main` and `side`, each a merge of the other's first commit, so that they
/// have two merge bases, that of `side` first. `texts` has `path` in the first
/// commit of all, in `main`'s and in `side`'s, and in the two merges.
fn criss_crossed(d: &Path, path: &str, texts: [Option<&str>; 5]) {
    git(d, &["init", "-q", "-b", "main"]);
    std::fs::write(d.join("beside"), "beside\n").unwrap();
    let mut made: Vec<String> = Vec::new();
    for (n, text) in texts.into_iter().enumerate() {
        match text {
            Some(text) => std::fs::write(d.join(path), text).unwrap(),
            None => std::fs::remove_file(d.join(path)).unwrap_or_default(),
        }
        git(d, &["add", "-A"]);
        let tree = git(d, &["write-tree"]);
        let parents: &[usize] = [&[][..], &[0], &[0], &[1, 2], &[2, 1]][n];
        let parents = parents.iter().flat_map(|n| ["-p", &made[*n]]);
        let out = git_command_in_test()
            .args(["commit-tree", &tree, "-m", "change"])
            .args(parents)
            .current_dir(d)
            .env(
                "GIT_COMMITTER_DATE",
                format!("@{} +0000", 1_000_000_000 + n),
            )
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        made.push(String::from_utf8(out.stdout).unwrap().trim().to_owned());
    }
    git(d, &["update-ref", "refs/heads/main", &made[3]]);
    git(d, &["update-ref", "refs/heads/side", &made[4]]);
    git(d, &["reset", "-q", "--hard"]);
    let bases = git(d, &["merge-base", "--all", "main", "side"]);
    assert_eq!(bases.lines().collect::<Vec<_>>(), [&made[2], &made[1]]);
}

/// The merge of the two bases stops at the file, and git merges on from there.
#[test]
fn a_file_both_sides_came_to_alike_after_changing_it_apart_is_as_they_have_it() {
    for then in [None, Some("both\n")] {
        let tmp = crate::tempdir().unwrap();
        let d = tmp.path();
        let texts = [Some("base\n"), Some("main\n"), Some("side\n"), then, then];
        criss_crossed(d, "f", texts);
        let session = crate::jj::engine::Session::open(d).unwrap();
        let derived = DerivedContentPolicy::vcs_default();
        for (onto, from) in [("main", "side"), ("side", "main")] {
            let made = super::merged_tree(&session, &id(d, onto), &id(d, from), &derived).unwrap();
            assert!(made.stop.is_none(), "{from} into {onto}");
            let tree = crate::jj::engine::tree_id(&made.tree).unwrap().to_string();
            assert_eq!(tree, git(d, &["rev-parse", "main^{tree}"]), "{then:?}");
        }
    }
}

/// The two bases made one and the same change, each in a commit of its own.
#[test]
fn a_change_made_twice_apart_and_in_both_merges_stays() {
    for then in [None, Some("both\n")] {
        for beside in [false, true] {
            let tmp = crate::tempdir().unwrap();
            let d = tmp.path();
            criss_crossed(d, "f", [Some("base\n"), then, then, then, then]);
            if beside {
                for (branch, file) in [("side", "s"), ("main", "m")] {
                    git(d, &["switch", "-q", branch]);
                    commit(d, file, "own\n", "own");
                }
            }
            let expected = git(d, &["merge-tree", "--write-tree", "main", "side"]);
            let session = crate::jj::engine::Session::open(d).unwrap();
            let derived = DerivedContentPolicy::vcs_default();
            let made = super::merged_tree(&session, &id(d, "main"), &id(d, "side"), &derived);
            let tree = crate::jj::engine::tree_id(&made.unwrap().tree).unwrap();
            assert_eq!(tree.to_string(), expected, "{then:?} beside {beside}");
        }
    }
}

/// jj's own merge, not rwv's.
#[test]
fn jj_still_brings_back_what_both_merge_bases_changed() {
    for then in [None, Some("both\n")] {
        let tmp = crate::tempdir().unwrap();
        let d = tmp.path();
        criss_crossed(d, "f", [Some("base\n"), then, then, then, then]);
        let session = crate::jj::engine::Session::open(d).unwrap();
        let sides = ["main", "side"].map(|branch| session.commit(&id(d, branch)).unwrap());
        let mut tx = session.transaction();
        let repo = tx.repo_mut();
        repo.index_commits(&sides).block_on().unwrap();
        let made = jj_lib::rewrite::merge_commit_trees(repo, &sides).block_on();
        let tree = crate::jj::engine::tree_id(&made.unwrap()).map(|tree| tree.to_string());
        let first = git(d, &["rev-list", "--max-parents=0", "main"]);
        let first = git(d, &["rev-parse", &format!("{first}^{{tree}}")]);
        assert_eq!(
            tree,
            Some(first),
            "jj merges several merge bases right now: rwv's own merge of them, `common_tree`, \
             can go"
        );
    }
}

/// The bases changed `f` apart, and each side kept its own when it took the
/// other's commit in. What was there before both is neither's.
#[test]
fn a_file_each_side_kept_its_own_way_after_taking_the_others_in_is_asked_for() {
    for [main, side] in [
        [Some("main\n"), Some("side\n")],
        [Some("main\n"), None],
        [None, Some("side\n")],
    ] {
        let tmp = crate::tempdir().unwrap();
        let d = tmp.path();
        criss_crossed(d, "f", [Some("base\n"), main, side, main, side]);
        let session = crate::jj::engine::Session::open(d).unwrap();
        let derived = DerivedContentPolicy::vcs_default();
        for (onto, from) in [("main", "side"), ("side", "main")] {
            let made = super::merged_tree(&session, &id(d, onto), &id(d, from), &derived).unwrap();
            let stages = made.stop.unwrap().stages;
            assert_eq!(stages.keys().collect::<Vec<_>>(), ["f"]);
            let held = |rev: &str| {
                let blob = git_out(d, &["rev-parse", "-q", "--verify", &format!("{rev}:f")]);
                let id = String::from_utf8(blob.stdout).unwrap();
                Some(id.trim().to_owned()).filter(|id| !id.is_empty())
            };
            let [_, ours, theirs] = stages["f"].map(|at| at.map(|(_, id)| id.to_string()));
            assert_eq!(
                [ours, theirs],
                [held(onto), held(from)],
                "{main:?} {side:?}"
            );
        }
    }
}

/// The bases changed `f` apart, `main` put it back and `side` kept `main`'s.
#[test]
fn a_file_put_back_where_the_merge_bases_disagree_is_asked_for() {
    let tmp = crate::tempdir().unwrap();
    let d = tmp.path();
    let texts = ["base\n", "main\n", "side\n", "base\n", "main\n"];
    criss_crossed(d, "f", texts.map(Some));
    let session = crate::jj::engine::Session::open(d).unwrap();
    let derived = DerivedContentPolicy::vcs_default();
    for (onto, from) in [("main", "side"), ("side", "main")] {
        let made = super::merged_tree(&session, &id(d, onto), &id(d, from), &derived).unwrap();
        let stop = made
            .stop
            .unwrap_or_else(|| panic!("{from} into {onto} asks nothing"));
        assert_eq!(stop.stages.keys().collect::<Vec<_>>(), ["f"]);
    }
}

/// The same of an `rwv.toml`.
#[test]
fn an_rwv_toml_the_merge_bases_disagree_on_is_asked_for_whole() {
    let of = |role| Some(manifest_of(&[("app", role), ("docs", Role::Owned)]));
    let [base, main, side] = [Role::Owned, Role::Fork, Role::Dependency].map(of);
    let tmp = crate::tempdir().unwrap();
    let d = tmp.path();
    let texts = [&base, &main, &side, &main, &side].map(Option::as_deref);
    criss_crossed(d, Manifest::FILE_NAME, texts);
    let session = crate::jj::engine::Session::open(d).unwrap();
    let derived = DerivedContentPolicy::vcs_default();
    let made = super::merged_tree(&session, &id(d, "main"), &id(d, "side"), &derived).unwrap();
    let stages = made.stop.unwrap().stages[Manifest::FILE_NAME];
    let options = session.repo.store().merge_options();
    let labels = ["ours", "base", "theirs"];
    let shown = super::merges::marked(&session.git, &stages, labels, options).unwrap();
    let shown = git(d, &["cat-file", "blob", &shown.unwrap().1.to_string()]);
    let halves = crate::git::shared::halves(&shown, crate::git::shared::DEFAULT_SIZE, false);
    let without_base = |half: String| half.split("\n|||||||").next().unwrap().trim().to_owned();
    let halves = halves.unwrap().map(without_base);
    assert_eq!(
        halves,
        [main, side].map(|text| text.unwrap().trim().to_owned())
    );
}

/// `main` and `side` each took `lib` out in a commit of its own, and each
/// merged the other's.
#[test]
fn a_member_both_sides_took_out_stays_out_beside_a_second_merge_base() {
    let of = |members: &[(&str, Role)]| Some(manifest_of(members));
    let (app, docs, lib) = (
        ("app", Role::Owned),
        ("docs", Role::Owned),
        ("lib", Role::Owned),
    );
    let without = of(&[app, docs]);
    for (main_then, side_then) in [
        (without.clone(), without.clone()),
        (
            of(&[("app", Role::Fork), docs]),
            of(&[app, ("docs", Role::Fork)]),
        ),
    ] {
        let tmp = crate::tempdir().unwrap();
        let d = tmp.path();
        let texts = [
            of(&[app, docs, lib]),
            without.clone(),
            without.clone(),
            main_then,
            side_then,
        ];
        criss_crossed(
            d,
            Manifest::FILE_NAME,
            texts.each_ref().map(Option::as_deref),
        );
        let session = crate::jj::engine::Session::open(d).unwrap();
        let derived = DerivedContentPolicy::vcs_default();
        for (onto, from) in [("main", "side"), ("side", "main")] {
            let made = super::merged_tree(&session, &id(d, onto), &id(d, from), &derived).unwrap();
            assert!(made.stop.is_none(), "{from} into {onto}");
            let tree = crate::jj::engine::tree_id(&made.tree).unwrap();
            let text = git(d, &["show", &format!("{tree}:{}", Manifest::FILE_NAME)]);
            let merged = Manifest::from_toml_str(&text).unwrap();
            let paths: Vec<_> = merged.iter_repo_paths().map(|path| path.as_str()).collect();
            assert!(!paths.iter().any(|path| path.ends_with("lib")), "{text}");
            assert_eq!(paths.len(), 2, "{text}");
        }
    }
}

fn manifest_of(members: &[(&str, Role)]) -> String {
    let entry = |(name, role): &(&str, Role)| {
        format!(
            "\n[repositories.\"x/{name}\"]\ntype = \"git\"\nurl = \"https://x.org/{name}.git\"\n\
             branch = \"main\"\nrole = \"{role}\"\n"
        )
    };
    let entries: String = members.iter().map(entry).collect();
    format!("history = \"linear\"\n{entries}")
}

const APP_AND_DOCS: [(&str, Role); 2] = [("app", Role::Owned), ("docs", Role::Owned)];
const APP_A_FORK: [(&str, Role); 2] = [("app", Role::Fork), ("docs", Role::Owned)];
const DOCS_AND_LIB: [(&str, Role); 2] = [("docs", Role::Owned), ("lib", Role::Owned)];

/// That a merge of `main` and `side` stops at `rwv.toml`, where `app` was taken
/// out on one side and made a fork on the other, and asks for `app` alone.
/// `beside`: the members both sides have.
fn assert_only_app_is_asked_for(d: &Path, beside: &[(&str, Role)]) {
    let session = crate::jj::engine::Session::open(d).unwrap();
    let derived = DerivedContentPolicy::vcs_default();
    for (onto, from) in [("main", "side"), ("side", "main")] {
        let made = super::merged_tree(&session, &id(d, onto), &id(d, from), &derived).unwrap();
        let mut stop = made.stop.unwrap_or_else(|| {
            let tree = crate::jj::engine::tree_id(&made.tree).unwrap();
            let held = git(d, &["show", &format!("{tree}:{}", Manifest::FILE_NAME)]);
            panic!("{from} into {onto} asks nothing:\n{held}")
        });
        let left = stop.left.remove(Manifest::FILE_NAME).unwrap().file.unwrap();
        let left = git(d, &["cat-file", "blob", &left.1.to_string()]);
        let halves = crate::git::shared::halves(&left, crate::git::shared::DEFAULT_SIZE, false);
        let halves = halves.unwrap_or_else(|| panic!("{from} into {onto} has no markers:\n{left}"));
        let mut halves = halves.map(|half| {
            let half = Manifest::from_toml_str(&half).unwrap();
            let members = half.iter_entries();
            let mut members: Vec<_> = members
                .map(|(path, entry)| (path.to_string(), entry.role))
                .collect();
            members.sort();
            members
        });
        halves.sort_by_key(Vec::len);
        let named = |(name, role): &(&str, Role)| (format!("x/{name}"), *role);
        let without: Vec<_> = beside.iter().map(named).collect();
        let with = [&[("x/app".to_owned(), Role::Fork)], &*without].concat();
        assert_eq!(halves, [without, with], "{from} into {onto}");
    }
}

/// As texts the two sides merge, `docs` made the fork.
#[test]
fn a_member_one_side_took_out_and_the_other_changed_is_asked_for() {
    let tmp = crate::tempdir().unwrap();
    let d = tmp.path();
    let toml = Manifest::FILE_NAME;
    git(d, &["init", "-q", "-b", "main"]);
    commit(d, toml, &manifest_of(&APP_AND_DOCS), "base");
    git(d, &["switch", "-q", "-c", "side"]);
    commit(d, toml, &manifest_of(&APP_A_FORK), "fork app");
    git(d, &["switch", "-q", "main"]);
    commit(d, toml, &manifest_of(&DOCS_AND_LIB), "lib for app");
    assert_only_app_is_asked_for(d, &DOCS_AND_LIB);
}

/// One side's `rwv.toml` is that of a merge base, so against that one the other
/// side alone changed it.
#[test]
fn a_member_asked_for_only_beside_a_second_merge_base_is_asked_for_too() {
    let [base, app, fork] = [&DOCS_AND_LIB, &APP_AND_DOCS, &APP_A_FORK].map(|of| manifest_of(of));
    let docs = manifest_of(&DOCS_AND_LIB[..1]);
    for [main, side, main_then, side_then] in
        [[&docs, &app, &docs, &fork], [&app, &docs, &fork, &docs]]
    {
        let tmp = crate::tempdir().unwrap();
        let texts = [&base, main, side, main_then, side_then].map(|text| Some(text.as_str()));
        criss_crossed(tmp.path(), Manifest::FILE_NAME, texts);
        assert_only_app_is_asked_for(tmp.path(), &DOCS_AND_LIB[..1]);
    }
}
