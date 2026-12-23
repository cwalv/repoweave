use super::*;
use std::time::Duration;

const ROLE: &str = "RWV_TEST_OPLOG_ROLE";
const DIR: &str = "RWV_TEST_OPLOG_DIR";
const DAY: u64 = 24 * 60 * 60 * 1000;

fn new(verb: &str) -> New {
    New {
        verb: verb.to_owned(),
        args: vec!["--flag".to_owned()],
        who: Who::this_process("ww"),
        undoes: None,
        seen: vec![Seen {
            repo: "a".into(),
            tip: "t0".into(),
        }],
        waits_on: Vec::new(),
    }
}

fn undo_of(verb: &str, target: &str) -> New {
    New {
        undoes: Some(target.to_owned()),
        ..new(verb)
    }
}

fn keep_all(_: &Entry) -> bool {
    true
}

fn begin(log: &Log, new: New) -> Writing {
    log.begin(new, &keep_all).unwrap()
}

fn finished(log: &Log, new: New) -> String {
    begin(log, new).finish().unwrap().id
}

fn every_kind() -> Vec<Change> {
    vec![
        Change::Ref {
            repo: "a".into(),
            name: "refs/heads/main".into(),
            old: Some("c0".into()),
            new: Some("c1".into()),
        },
        Change::Ref {
            repo: "a".into(),
            name: "refs/heads/made".into(),
            old: None,
            new: Some("c2".into()),
        },
        Change::Ref {
            repo: "a".into(),
            name: "refs/heads/gone".into(),
            old: Some("c3".into()),
            new: None,
        },
        Change::Rewritten {
            repo: "b".into(),
            commits: vec![
                Rewrite {
                    original: "o1".into(),
                    copy: "k1".into(),
                },
                Rewrite {
                    original: "o2".into(),
                    copy: "k2".into(),
                },
            ],
        },
        Change::Checkout {
            repo: "a".into(),
            checkout: "ww1/a".into(),
            branch: Some("feat".into()),
            old: Some("c0".into()),
            new: Some("c1".into()),
        },
        Change::Checkout {
            repo: "a".into(),
            checkout: "ww2/a".into(),
            branch: None,
            old: None,
            new: Some("c1".into()),
        },
        Change::BranchRecord {
            repo: "a".into(),
            branch: "feat".into(),
            old: None,
            new: Some("r1".into()),
        },
        Change::Workweave {
            repo: "p".into(),
            old: None,
            new: Some(WorkweaveFiles {
                index_entry: "ix".into(),
                marker: "mk".into(),
            }),
        },
        Change::Capture {
            repo: "a".into(),
            checkout: "ww1/a".into(),
            name: "cap-1".into(),
        },
        Change::PutBack {
            repo: "a".into(),
            checkout: "ww1/a".into(),
            name: "cap-0".into(),
        },
    ]
}

fn log_in(dir: &Path) -> Log {
    Log::at(dir.join("log"))
}

fn child(test: &str, role: &str, dir: &Path) -> std::process::Child {
    crate::test_env::command(std::env::current_exe().unwrap())
        .args(["--exact", test, "--test-threads=1", "--nocapture"])
        .env(ROLE, role)
        .env(DIR, dir)
        .spawn()
        .unwrap()
}

fn wait_for(path: &Path) {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while !path.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "{} never came",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn every_kind_of_change_round_trips_through_the_file_in_its_rounds() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let kinds = every_kind();
    let mut writing = begin(&log, new("land"));
    let id = writing.entry().id.clone();
    assert!(log.entry(&id).unwrap().rounds.is_empty());
    writing.add_round(kinds[..4].to_vec()).unwrap();
    assert_eq!(log.entry(&id).unwrap().rounds, vec![kinds[..4].to_vec()]);
    writing.add_note("a", "operation 1f2e").unwrap();
    writing.add_round(kinds[4..].to_vec()).unwrap();
    let read = log.entry(&id).unwrap();
    assert_eq!(read.rounds, vec![kinds[..4].to_vec(), kinds[4..].to_vec()]);
    assert_eq!(read.changes(), kinds);
    assert_eq!(
        read.seen,
        vec![Seen {
            repo: "a".into(),
            tip: "t0".into()
        }]
    );
    assert_eq!(read.notes.len(), 1);
    assert_eq!(read.phase, Phase::Open);
}

#[test]
fn the_inverse_exchanges_old_and_new_newest_first_over_all_rounds() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let kinds = every_kind();
    let mut writing = begin(&log, new("land"));
    writing.add_round(kinds[..3].to_vec()).unwrap();
    writing.add_round(kinds[3..].to_vec()).unwrap();
    let entry = writing.finish().unwrap();
    let back = entry.inverse();
    assert_eq!(back.len(), kinds.len());
    assert_eq!(
        back[0],
        Change::Capture {
            repo: "a".into(),
            checkout: "ww1/a".into(),
            name: "cap-0".into()
        }
    );
    assert_eq!(
        back[1],
        Change::PutBack {
            repo: "a".into(),
            checkout: "ww1/a".into(),
            name: "cap-1".into()
        }
    );
    assert_eq!(
        back[2],
        Change::Workweave {
            repo: "p".into(),
            old: Some(WorkweaveFiles {
                index_entry: "ix".into(),
                marker: "mk".into()
            }),
            new: None,
        }
    );
    assert_eq!(
        back[3],
        Change::BranchRecord {
            repo: "a".into(),
            branch: "feat".into(),
            old: Some("r1".into()),
            new: None
        }
    );
    assert_eq!(
        back[4],
        Change::Checkout {
            repo: "a".into(),
            checkout: "ww2/a".into(),
            branch: None,
            old: Some("c1".into()),
            new: None
        }
    );
    assert_eq!(
        back[6],
        Change::Rewritten {
            repo: "b".into(),
            commits: vec![
                Rewrite {
                    original: "k1".into(),
                    copy: "o1".into()
                },
                Rewrite {
                    original: "k2".into(),
                    copy: "o2".into()
                },
            ],
        }
    );
    assert_eq!(
        back[7],
        Change::Ref {
            repo: "a".into(),
            name: "refs/heads/gone".into(),
            old: None,
            new: Some("c3".into())
        }
    );
    assert_eq!(inverse(&back), kinds);
    assert_eq!(inverse(&[]), Vec::<Change>::new());
}

#[test]
fn an_entry_is_on_disk_before_any_change_and_resumes_open() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let id = begin(&log, new("sync")).entry().id.clone();
    let mut again = log.resume(&id).unwrap();
    again.add_round(every_kind()).unwrap();
    again.finish().unwrap();
    assert!(log.resume(&id).is_err());
}

#[test]
fn entries_written_on_the_same_heads_make_two_heads_and_both_stand() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let root = begin(&log, new("root")).entry().id.clone();
    let heads = log.heads().unwrap();
    assert_eq!(heads, vec![root]);
    let a = log
        .begin_on(now_ms(), heads.clone(), new("a"))
        .unwrap()
        .entry()
        .id
        .clone();
    let b = log
        .begin_on(now_ms(), heads, new("b"))
        .unwrap()
        .entry()
        .id
        .clone();
    let mut now = log.heads().unwrap();
    now.sort();
    let mut want = vec![a, b];
    want.sort();
    assert_eq!(now, want);
    let merged = begin(&log, new("c"));
    assert_eq!(merged.entry().parents.len(), 2);
    assert_eq!(log.heads().unwrap(), vec![merged.entry().id.clone()]);
}

#[test]
fn processes_writing_at_once_each_keep_every_entry() {
    const NAME: &str = "oplog::tests::processes_writing_at_once_each_keep_every_entry";
    const WRITERS: usize = 6;
    const EACH: usize = 5;
    if let Ok(role) = std::env::var(ROLE) {
        let dir = PathBuf::from(std::env::var(DIR).unwrap());
        std::fs::write(dir.join(format!("ready-{role}")), "").unwrap();
        wait_for(&dir.join("go"));
        let log = log_in(&dir);
        for i in 0..EACH {
            finished(&log, new(&format!("{role}-{i}")));
        }
        return;
    }
    let tmp = crate::tempdir().unwrap();
    let mut children: Vec<_> = (0..WRITERS)
        .map(|i| child(NAME, &i.to_string(), tmp.path()))
        .collect();
    for i in 0..WRITERS {
        wait_for(&tmp.path().join(format!("ready-{i}")));
    }
    std::fs::write(tmp.path().join("go"), "").unwrap();
    for c in &mut children {
        assert!(c.wait().unwrap().success());
    }
    let log = log_in(tmp.path());
    assert_eq!(log.list().unwrap().len(), WRITERS * EACH);
    let entries = log.entries().unwrap();
    assert_eq!(
        entries.len(),
        WRITERS * EACH,
        "an entry was lost or unreadable"
    );
    let mut verbs: Vec<_> = entries.iter().map(|e| e.verb.clone()).collect();
    verbs.sort();
    verbs.dedup();
    assert_eq!(verbs.len(), WRITERS * EACH);
    assert!(entries.iter().all(|e| e.phase == Phase::Done));
    let ids: std::collections::BTreeSet<_> = entries.iter().map(|e| e.id.as_str()).collect();
    assert!(entries
        .iter()
        .flat_map(|e| &e.parents)
        .all(|p| ids.contains(p.as_str())));
}

#[test]
fn undoes_written_at_once_by_two_processes_both_stand_and_the_target_reads_taken_back() {
    const NAME: &str = "oplog::tests::undoes_written_at_once_by_two_processes_both_stand_and_the_target_reads_taken_back";
    if let Ok(role) = std::env::var(ROLE) {
        let dir = PathBuf::from(std::env::var(DIR).unwrap());
        std::fs::write(dir.join(format!("ready-{role}")), "").unwrap();
        wait_for(&dir.join("go"));
        let target = std::fs::read_to_string(dir.join("target")).unwrap();
        finished(&log_in(&dir), undo_of(&format!("undo-{role}"), &target));
        return;
    }
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let target = finished(&log, new("land"));
    std::fs::write(tmp.path().join("target"), &target).unwrap();
    let mut children: Vec<_> = (0..2)
        .map(|i| child(NAME, &i.to_string(), tmp.path()))
        .collect();
    for i in 0..2 {
        wait_for(&tmp.path().join(format!("ready-{i}")));
    }
    std::fs::write(tmp.path().join("go"), "").unwrap();
    for c in &mut children {
        assert!(c.wait().unwrap().success());
    }
    let entries = log.entries().unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(
        entries
            .iter()
            .filter(|e| e.undoes.as_deref() == Some(&target))
            .count(),
        2
    );
    assert!(matches!(
        log.states().unwrap()[&target],
        State::TakenBack { .. }
    ));
}

#[test]
fn an_open_entry_whose_process_is_dead_reads_as_open() {
    const NAME: &str = "oplog::tests::an_open_entry_whose_process_is_dead_reads_as_open";
    if std::env::var(ROLE).is_ok() {
        let dir = PathBuf::from(std::env::var(DIR).unwrap());
        let mut writing = begin(&log_in(&dir), new("land"));
        writing.add_round(every_kind()).unwrap();
        return;
    }
    let tmp = crate::tempdir().unwrap();
    let mut c = child(NAME, "dies", tmp.path());
    let pid = c.id();
    assert!(c.wait().unwrap().success());
    let log = log_in(tmp.path());
    let open = log.open_entries().unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].who.pid, pid);
    assert_eq!(open[0].phase, Phase::Open);
    assert!(open[0].holder_gone());
    assert_eq!(open[0].changes(), every_kind());
    let mine = begin(&log, new("live"));
    assert!(!mine.entry().holder_gone());
    assert_eq!(log.open_entries().unwrap().len(), 2);
    assert_eq!(log.prune(&keep_all).unwrap(), Vec::<String>::new());
}

#[test]
fn an_entry_reads_open_done_or_taken_back_by_which_undos_stand() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let e = finished(&log, new("land"));
    let state = |id: &str| log.states().unwrap()[id].clone();
    assert_eq!(state(&e), State::Done);

    let mut open_undo = begin(&log, undo_of("undo", &e));
    assert_eq!(state(&e), State::Done);
    open_undo.add_round(every_kind()).unwrap();
    let u1 = open_undo.finish().unwrap().id;
    assert_eq!(state(&e), State::TakenBack { by: u1.clone() });
    assert_eq!(state(&u1), State::Done);

    let u2 = finished(&log, undo_of("undo", &u1));
    assert_eq!(state(&u1), State::TakenBack { by: u2.clone() });
    assert_eq!(state(&e), State::Done);

    let u3 = finished(&log, undo_of("undo", &e));
    assert_eq!(state(&e), State::TakenBack { by: u3.clone() });
    assert_eq!(state(&u3), State::Done);
    assert_eq!(state(&u2), State::Done);
    assert_eq!(state(&u1), State::TakenBack { by: u2 });
}

#[test]
fn an_open_entry_that_was_aborted_no_longer_reads_open() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let stopped = begin(&log, new("land")).entry().id.clone();
    assert_eq!(log.open_entries().unwrap().len(), 1);
    let abort = finished(&log, undo_of("abort", &stopped));
    assert_eq!(
        log.states().unwrap()[&stopped],
        State::TakenBack { by: abort }
    );
    assert!(log.open_entries().unwrap().is_empty());
    assert!(log.resume(&stopped).is_err());
}

fn unreadable_files(log: &Log) {
    std::fs::create_dir_all(&log.dir).unwrap();
    std::fs::write(
        log.dir.join("0000000000001-torn0000.json"),
        b"{\"version\": 2, \"id\": \"x",
    )
    .unwrap();
    std::fs::write(
        log.dir.join("0000000000002-future00.json"),
        b"{\"version\": 99, \"anything\": [1]}",
    )
    .unwrap();
}

#[test]
fn a_torn_or_unknown_version_file_is_reported_and_never_deleted() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    unreadable_files(&log);
    let listed = log.list().unwrap();
    assert!(matches!(listed[0].read, Read::Torn(_)));
    assert!(matches!(listed[1].read, Read::UnknownVersion(ref v) if v == 99));
    assert!(log.entry("0000000000001-torn0000").is_err());
    log.begin_at(5 * DAY, new("old")).unwrap().finish().unwrap();
    log.begin_at(100 * DAY, new("new"))
        .unwrap()
        .finish()
        .unwrap();
    let removed = log.prune_at(100 * DAY, &keep_all).unwrap();
    assert_eq!(removed.len(), 1);
    assert!(log.dir.join("0000000000001-torn0000.json").exists());
    assert!(log.dir.join("0000000000002-future00.json").exists());
    assert_eq!(std::fs::read_dir(&log.dir).unwrap().count(), 3);
}

#[test]
fn a_file_of_the_first_format_is_reported_not_read() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    std::fs::create_dir_all(&log.dir).unwrap();
    std::fs::write(
        log.dir.join("0000000000003-first000.json"),
        b"{\"version\": 1}",
    )
    .unwrap();
    assert!(matches!(
        log.list().unwrap()[0].read,
        Read::UnknownVersion(_)
    ));
    assert!(log.entries().unwrap().is_empty());
}

#[test]
fn pruning_removes_old_finished_entries_and_keeps_recent_ones() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    log.begin_at(DAY, new("old")).unwrap().finish().unwrap();
    log.begin_at(40 * DAY, new("mid"))
        .unwrap()
        .finish()
        .unwrap();
    log.begin_at(60 * DAY, new("recent")).unwrap();
    let removed = log.prune_at(60 * DAY + DAY, &keep_all).unwrap();
    assert_eq!(removed.len(), 1);
    let left: Vec<_> = log.entries().unwrap().into_iter().map(|e| e.verb).collect();
    assert_eq!(left, vec!["mid", "recent"]);
}

#[test]
fn an_open_entry_is_never_pruned_and_keeps_its_ancestors_to_the_last_finished_one() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    log.begin_at(DAY, new("first")).unwrap().finish().unwrap();
    log.begin_at(2 * DAY, new("last-done"))
        .unwrap()
        .finish()
        .unwrap();
    log.begin_at(3 * DAY, new("open1")).unwrap();
    log.begin_at(4 * DAY, new("open2")).unwrap();
    let removed = log.prune_at(200 * DAY, &keep_all).unwrap();
    assert_eq!(removed.len(), 1);
    let left: Vec<_> = log.entries().unwrap().into_iter().map(|e| e.verb).collect();
    assert_eq!(left, vec!["last-done", "open1", "open2"]);
}

#[test]
fn an_entry_the_caller_refuses_to_let_go_is_kept() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    log.begin_at(DAY, new("reached")).unwrap().finish().unwrap();
    log.begin_at(2 * DAY, new("free"))
        .unwrap()
        .finish()
        .unwrap();
    log.begin_at(3 * DAY, new("also free"))
        .unwrap()
        .finish()
        .unwrap();
    let asked = std::cell::RefCell::new(Vec::new());
    let removed = log
        .prune_at(200 * DAY, &|e| {
            asked.borrow_mut().push(e.verb.clone());
            e.verb != "reached"
        })
        .unwrap();
    assert_eq!(removed.len(), 2);
    let left: Vec<_> = log.entries().unwrap().into_iter().map(|e| e.verb).collect();
    assert_eq!(left, vec!["reached"]);
    assert_eq!(asked.borrow().len(), 3);
}

#[test]
fn an_entry_that_is_not_old_enough_is_not_asked_about() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    log.begin_at(10 * DAY, new("young"))
        .unwrap()
        .finish()
        .unwrap();
    let removed = log
        .prune_at(11 * DAY, &|_| panic!("asked about an entry that stays"))
        .unwrap();
    assert!(removed.is_empty());
}

#[test]
fn an_undo_goes_only_with_or_after_the_entry_it_takes_back() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let e = log.begin_at(DAY, new("land")).unwrap().finish().unwrap().id;
    log.begin_at(2 * DAY, undo_of("undo", &e))
        .unwrap()
        .finish()
        .unwrap();
    let removed = log
        .prune_at(200 * DAY, &|entry| entry.verb != "land")
        .unwrap();
    assert!(
        removed.is_empty(),
        "the undo went and the land read as done again"
    );
    assert!(matches!(log.states().unwrap()[&e], State::TakenBack { .. }));
    let removed = log.prune_at(200 * DAY, &keep_all).unwrap();
    assert_eq!(removed.len(), 2);
    assert!(log.entries().unwrap().is_empty());
}
