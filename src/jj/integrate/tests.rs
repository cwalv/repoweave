use crate::git::git_command_in_test;
use crate::op_state::OpId;
use crate::vcs::{
    Checkout, CommitId, CommitWhat, Conclude, DerivedContentPolicy, Effect, Integrated,
    Integration, Outcome, RecordKey, Resumed, Rewrites, StoppedKind, Vcs as _,
};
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
fn a_stop_cut_short_puts_the_branch_back_where_the_copy_began() {
    let f = Fixture::new();
    let d = f.dir();
    let k = key();
    stopped(&f, &k);
    let tip = id(d, "main");
    let stand = |at: &CommitId| serde_json::json!({"branch": "main", "at": at});
    let writing = serde_json::json!({
        "pid": 0,
        "checkout": [stand(&f.start), stand(&tip)],
        "moves": [{"name": "refs/heads/main", "from": f.start, "to": tip}],
        "stops": true,
        "record": null,
    });
    std::fs::write(d.join(".git/rwv-jj-writing"), writing.to_string()).unwrap();
    let view = f.open().view().unwrap();
    assert!(view.stopped.is_none(), "{:?}", view.stopped);
    assert!(view.edits.is_empty(), "{:?}", view.edits);
    assert_eq!(id(d, "main"), f.start);
    clean(d);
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

#[test]
fn a_copy_whose_merge_driver_fails_stops_as_a_conflict() {
    let f = Fixture::new();
    let k = key();
    git(f.dir(), &["config", "merge.broken.driver", "exit 1"]);
    let attributes = f.dir().join(".git/info/attributes");
    std::fs::write(attributes, "* merge=broken\n").unwrap();
    stopped(&f, &k);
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
