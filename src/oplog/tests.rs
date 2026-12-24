use super::entry::{inverse, Bytes, Rewrite};
use super::*;
use crate::refusal::kind_of;
use std::time::Duration;

const ROLE: &str = "RWV_TEST_OPLOG_ROLE";
const DIR: &str = "RWV_TEST_OPLOG_DIR";
const DAY: u64 = 24 * 60 * 60 * 1000;

/// A verb that runs in a workspace of its own name.
fn new(verb: &str) -> New {
    New {
        verb: verb.to_owned(),
        args: vec!["--flag".to_owned()],
        who: Who::this_process(verb),
        workspaces: vec![verb.to_owned()],
        takes_back: None,
        seen: vec![Seen {
            repo: "a".into(),
            branch: Some("b".into()),
            tip: "t0".into(),
            upstream: BTreeMap::from([("refs/remotes/r/b".into(), "t1".into())]),
        }],
    }
}

fn undo_of(verb: &str, target: &str) -> New {
    New {
        takes_back: Some(target.to_owned()),
        ..new(verb)
    }
}

fn keep_all(_: &Head) -> bool {
    true
}

fn begin(log: &Log, new: New) -> Writing {
    log.begin(new, &keep_all).unwrap()
}

fn ended(mut writing: Writing) -> String {
    writing.end_round(Ends::Whole).unwrap();
    writing.entry().head.id.clone()
}

fn finished(log: &Log, new: New) -> String {
    ended(begin(log, new))
}

fn at_a_stop() -> Ends {
    Ends::AtAStop {
        waits_on: vec!["a: f".to_owned()],
    }
}

/// The entries of the log, every file of which can be read.
fn entries(log: &Log) -> Vec<Entry> {
    let (entries, unreadable) = log.entries().unwrap();
    assert_eq!(unreadable, []);
    entries
}

fn open_ids(log: &Log) -> Vec<String> {
    let id = |open| match open {
        OpenEntry::Entry(entry) => entry.head.id,
        OpenEntry::Unreadable(unreadable) => panic!("{unreadable}"),
    };
    log.open_entries().unwrap().into_iter().map(id).collect()
}

fn every_kind() -> Vec<Change> {
    vec![
        Change::EditsMoved {
            repo: "a".into(),
            checkout: "ww1/a".into(),
            found: "e0".into(),
            left: "e1".into(),
        },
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
                    original: Some("o1".into()),
                    copy: Some("k1".into()),
                },
                Rewrite {
                    original: Some("dropped".into()),
                    copy: None,
                },
            ],
        },
        Change::Checkout {
            repo: "a".into(),
            checkout: "ww1/a".into(),
            dir: None,
            branch: Some("feat".into()),
            old: Some("c0".into()),
            new: Some("c1".into()),
        },
        Change::Checkout {
            repo: "a".into(),
            checkout: "ww2/a".into(),
            dir: None,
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
        Change::File {
            path: "/w/state".into(),
            old: Some(Bytes(b"\xff\0".to_vec())),
            new: Some(Bytes(b"[1]".to_vec())),
        },
        Change::WorkingCopy {
            repo: "a".into(),
            checkout: "ww1/a".into(),
            old: Some("w0".into()),
            new: None,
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
    let id = writing.entry().head.id.clone();
    assert!(log.entry(&id).unwrap().rounds.is_empty());
    let changes = |entry: &Entry| -> Vec<Vec<Change>> {
        entry.rounds.iter().map(|r| r.changes.clone()).collect()
    };
    for change in &kinds[..4] {
        writing.record(vec![change.clone()]).unwrap();
        assert_eq!(log.entry(&id).unwrap(), *writing.entry());
    }
    writing.end_round(at_a_stop()).unwrap();
    writing.add_note("a", "operation 1f2e").unwrap();
    writing.plan(kinds[4..].to_vec(), Ends::Whole).unwrap();
    let read = log.entry(&id).unwrap();
    assert_eq!(changes(&read), [kinds[..4].to_vec(), kinds[4..].to_vec()]);
    assert_eq!(read.changes(), kinds);
    assert_eq!(read.seen, new("land").seen);
    assert_eq!(read.notes.len(), 1);
    assert_eq!((read.written, read.reads()), (1, Stands::Open));
}

#[test]
fn the_inverse_exchanges_old_and_new_newest_first_over_all_rounds() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let kinds = every_kind();
    let mut writing = begin(&log, new("land"));
    writing.record(kinds[..3].to_vec()).unwrap();
    writing.end_round(at_a_stop()).unwrap();
    writing.record(kinds[3..].to_vec()).unwrap();
    writing.end_round(Ends::Whole).unwrap();
    let entry = writing.entry().clone();
    let back = entry.inverse();
    assert_eq!(back.len(), kinds.len());
    assert_eq!(
        back[0],
        Change::WorkingCopy {
            repo: "a".into(),
            checkout: "ww1/a".into(),
            old: None,
            new: Some("w0".into()),
        }
    );
    assert_eq!(
        back[1],
        Change::File {
            path: "/w/state".into(),
            old: Some(Bytes(b"[1]".to_vec())),
            new: Some(Bytes(b"\xff\0".to_vec())),
        }
    );
    assert_eq!(
        back[2],
        Change::BranchRecord {
            repo: "a".into(),
            branch: "feat".into(),
            old: Some("r1".into()),
            new: None
        }
    );
    assert_eq!(
        back[3],
        Change::Checkout {
            repo: "a".into(),
            checkout: "ww2/a".into(),
            dir: None,
            branch: None,
            old: Some("c1".into()),
            new: None
        }
    );
    assert_eq!(
        back[5],
        Change::Rewritten {
            repo: "b".into(),
            commits: vec![
                Rewrite {
                    original: Some("k1".into()),
                    copy: Some("o1".into())
                },
                Rewrite {
                    original: None,
                    copy: Some("dropped".into())
                },
            ],
        }
    );
    assert_eq!(
        back[6],
        Change::Ref {
            repo: "a".into(),
            name: "refs/heads/gone".into(),
            old: None,
            new: Some("c3".into())
        }
    );
    assert_eq!(
        back.last(),
        Some(&Change::EditsMoved {
            repo: "a".into(),
            checkout: "ww1/a".into(),
            found: "e1".into(),
            left: "e0".into(),
        })
    );
    assert_eq!(inverse(&back), kinds);
    assert_eq!(inverse(&[]), Vec::<Change>::new());
}

#[test]
fn an_entry_reads_open_stopped_or_ended_by_its_rounds_and_how_many_are_written() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let mut land = begin(&log, new("land"));
    let id = land.entry().head.id.clone();
    let reads = || log.entry(&id).unwrap().reads();
    assert_eq!(reads(), Stands::Open, "no round yet");
    land.record(every_kind()).unwrap();
    assert_eq!(reads(), Stands::Open, "a round begun and not ended");
    assert_eq!(log.states().unwrap()[&id], State::Open);
    land.end_round(at_a_stop()).unwrap();
    assert_eq!(reads(), Stands::Stopped);
    assert_eq!(log.states().unwrap()[&id], State::Stopped);
    assert_eq!(open_ids(&log), std::slice::from_ref(&id));

    let mut again = log.resume(&id).unwrap();
    again.record(every_kind()).unwrap();
    assert_eq!(reads(), Stands::Open, "the second round is begun");
    assert_eq!(open_ids(&log), std::slice::from_ref(&id));
    again.end_round(Ends::Whole).unwrap();
    assert_eq!(reads(), Stands::Ended);
    assert_eq!(log.entry(&id).unwrap().rounds.len(), 2);
    assert!(open_ids(&log).is_empty());
}

#[test]
fn an_ended_entry_is_never_changed() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let mut writing = begin(&log, new("sync"));
    let stale = log.resume(&writing.entry().head.id).unwrap();
    writing.end_round(Ends::Whole).unwrap();
    let id = writing.entry().head.id.clone();
    let file = log.file_of(&id);
    let was = std::fs::read(&file).unwrap();
    for mut writing in [writing, stale] {
        assert!(writing.record(every_kind()).is_err());
        assert!(writing.plan(every_kind(), Ends::Whole).is_err());
        assert!(writing.wrote_round().is_err());
        assert!(writing.end_round(at_a_stop()).is_err());
        assert!(writing.add_note("a", "late").is_err());
    }
    assert!(log.resume(&id).is_err());
    finished(&log, undo_of("undo", &id));
    assert_eq!(std::fs::read(&file).unwrap(), was);
}

#[test]
fn a_planned_round_cut_short_says_what_is_left_and_a_recorded_one_refuses() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let kinds = every_kind();
    let mut planned = begin(&log, new("lock"));
    planned.plan(kinds[..2].to_vec(), Ends::Whole).unwrap();
    planned.plan(kinds[2..].to_vec(), Ends::Whole).unwrap();
    planned.wrote_round().unwrap();
    assert_eq!(planned.entry().reads(), Stands::Open);
    let left = log.entry(&planned.entry().head.id).unwrap();
    let left: Vec<_> = left.to_do().unwrap().iter().map(|r| &r.changes).collect();
    assert_eq!(left, [&kinds[2..]]);
    assert!(planned.record(kinds.clone()).is_err());
    planned.wrote_round().unwrap();
    assert_eq!(planned.entry().reads(), Stands::Ended);

    let mut recorded = begin(&log, new("land"));
    recorded.record(kinds.clone()).unwrap();
    assert!(recorded.wrote_round().is_err());
    assert!(recorded.plan(kinds.clone(), Ends::Whole).is_err());
    let cut_short = log.entry(&recorded.entry().head.id).unwrap();
    let refused = cut_short.to_do().unwrap_err();
    assert_eq!(kind_of(&refused), Some(RefusalKind::ContinueGoesOn));
    let why = refused.to_string();
    assert!(
        // rwv-advice: not-an-invocation
        why.contains("`rwv land") && why.contains("--continue` goes on"),
        "{why}"
    );
    assert_eq!(cut_short.inverse(), inverse(&kinds));
}

#[test]
fn a_workspace_has_one_open_entry() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let both = New {
        workspaces: vec!["ww".to_owned(), "main".to_owned()],
        ..new("land")
    };
    let land = begin(&log, both).entry().head.id.clone();
    let in_main = |verb, takes_back: Option<&String>| New {
        workspaces: vec!["main".to_owned()],
        takes_back: takes_back.cloned(),
        ..new(verb)
    };
    let refused = |new| log.begin(new, &keep_all).map(drop).unwrap_err().to_string();
    let why = refused(in_main("sync", None));
    assert!(why.contains("`rwv land` is not finished in main"), "{why}");
    assert!(why.contains(&land), "{why}");
    let err = log
        .begin(in_main("sync", None), &keep_all)
        .map(drop)
        .unwrap_err();
    assert_eq!(kind_of(&err), Some(RefusalKind::UnfinishedVerb));
    begin(&log, new("elsewhere"));
    let abort = begin(&log, in_main("abort", Some(&land)));
    refused(in_main("abort", Some(&land)));
    refused(in_main("sync", None));
    ended(abort);
    finished(&log, in_main("sync", None));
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
    let entries = entries(&log);
    assert_eq!(
        entries.len(),
        WRITERS * EACH,
        "an entry was lost or unreadable"
    );
    let mut verbs: Vec<_> = entries.iter().map(|e| e.verb.clone()).collect();
    verbs.sort();
    verbs.dedup();
    assert_eq!(verbs.len(), WRITERS * EACH);
    assert!(entries.iter().all(|e| e.reads() == Stands::Ended));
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
    let entries = entries(&log);
    assert_eq!(entries.len(), 3);
    assert_eq!(
        entries
            .iter()
            .filter(|e| e.head.takes_back.as_deref() == Some(&target))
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
        writing.record(every_kind()).unwrap();
        return;
    }
    let tmp = crate::tempdir().unwrap();
    let mut c = child(NAME, "dies", tmp.path());
    let pid = c.id();
    assert!(c.wait().unwrap().success());
    let log = log_in(tmp.path());
    let [id] = open_ids(&log).try_into().unwrap();
    let open = log.entry(&id).unwrap();
    assert_eq!(open.who.pid, pid);
    assert_eq!(open.reads(), Stands::Open);
    assert!(open.holder_gone());
    assert_eq!(open.changes(), every_kind());
    let mine = begin(&log, new("live"));
    assert!(!mine.entry().holder_gone());
    assert_eq!(log.open_entries().unwrap().len(), 2);
    assert_eq!(log.prune(&keep_all).unwrap(), Vec::<String>::new());
}

#[test]
fn an_entry_reads_ended_or_taken_back_by_which_undos_stand() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let e = finished(&log, new("land"));
    let state = |id: &str| log.states().unwrap()[id].clone();
    assert_eq!(state(&e), State::Ended);

    let mut open_undo = begin(&log, undo_of("undo", &e));
    assert_eq!(state(&e), State::Ended);
    open_undo.record(every_kind()).unwrap();
    assert_eq!(state(&e), State::Ended);
    let u1 = ended(open_undo);
    assert_eq!(state(&e), State::TakenBack { by: u1.clone() });
    assert_eq!(state(&u1), State::Ended);

    let u2 = finished(&log, undo_of("undo", &u1));
    assert_eq!(state(&u1), State::TakenBack { by: u2.clone() });
    assert_eq!(state(&e), State::Ended);

    let u3 = finished(&log, undo_of("undo", &e));
    assert_eq!(state(&e), State::TakenBack { by: u3.clone() });
    assert_eq!(state(&u3), State::Ended);
    assert_eq!(state(&u2), State::Ended);
    assert_eq!(state(&u1), State::TakenBack { by: u2 });
}

#[test]
fn an_open_or_stopped_entry_goes_back_by_an_abort_which_is_an_entry_too() {
    for stopped in [false, true] {
        let tmp = crate::tempdir().unwrap();
        let log = log_in(tmp.path());
        let mut land = begin(&log, new("land"));
        land.record(every_kind()).unwrap();
        if stopped {
            land.end_round(at_a_stop()).unwrap();
        }
        let land = land.entry().head.id.clone();
        let was = log.states().unwrap()[&land].clone();
        let mut abort = begin(&log, undo_of("abort", &land));
        abort.record(log.entry(&land).unwrap().inverse()).unwrap();
        let by = abort.entry().head.id.clone();
        let state = |id: &str| log.states().unwrap()[id].clone();
        assert_eq!(state(&land), State::GoingBack { by: by.clone() });
        assert_eq!(
            open_ids(&log),
            std::slice::from_ref(&by),
            "the abort is the one to finish"
        );
        let why = log.resume(&land).map(drop).unwrap_err();
        assert_eq!(kind_of(&why), Some(RefusalKind::ResumeContradictsRecord));
        assert!(why.to_string().contains("run `rwv abort` to finish it"));
        assert!(log.prune_at(u64::MAX, &keep_all).unwrap().is_empty());

        let back = finished(&log, undo_of("abort", &by));
        assert_eq!(state(&by), State::TakenBack { by: back });
        assert_eq!(state(&land), was);

        let by = finished(&log, undo_of("abort", &land));
        assert_eq!(state(&land), State::TakenBack { by });
        assert!(open_ids(&log).is_empty());
        assert!(log.resume(&land).is_err());
    }
}

/// Files no release can judge.
fn torn_files(log: &Log) {
    std::fs::create_dir_all(&log.dir).unwrap();
    let files = [
        (
            "0000000000001-torn0000",
            "{\"head\": {\"version\": 3, \"id\": \"x",
        ),
        (
            "0000000000002-damaged0",
            "{\"head\": {\"release\": \"9.9.9\"}}",
        ),
        ("0000000000003-nohead00", "{\"version\": 2}"),
    ];
    for (id, text) in files {
        std::fs::write(log.file_of(id), text).unwrap();
    }
}

/// An entry of version 6 in `workspace`, whose rest this release cannot read.
fn of_a_later_version(
    log: &Log,
    at: u64,
    workspace: &str,
    stands: Stands,
    back: Option<&str>,
) -> String {
    std::fs::create_dir_all(&log.dir).unwrap();
    let id = format!("{at:013}-later");
    let head = Head {
        version: 6,
        release: "9.9.9".to_owned(),
        id: id.clone(),
        created_ms: at,
        workspaces: vec![workspace.to_owned(), "beside".to_owned()],
        takes_back: back.map(str::to_owned),
        stands,
    };
    let text = serde_json::json!({ "head": head, "anything": [1] });
    std::fs::write(log.file_of(&id), text.to_string()).unwrap();
    id
}

#[test]
fn a_file_with_no_head_to_read_is_open_everywhere_and_nothing_begins_beside_it() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let land = begin(&log, new("land")).entry().head.id.clone();
    torn_files(&log);
    let open = log.open_entries().unwrap();
    let shown = |open: &OpenEntry| match open {
        OpenEntry::Entry(entry) => entry.head.id.clone(),
        OpenEntry::Unreadable(unreadable) => unreadable.to_string(),
    };
    let shown: Vec<String> = open.iter().map(shown).collect();
    assert_eq!((shown.len(), &shown[0]), (4, &land));
    let says = [
        ("torn0000", "it is not whole"),
        ("damaged0", "rwv 9.9.9 wrote it, and it is not whole"),
        ("nohead00", "it is not whole"),
    ];
    for (shown, (id, why)) in shown[1..].iter().zip(says) {
        assert!(shown.contains(id) && shown.contains(why), "{shown}");
        assert!(
            shown.contains("abort --discard-unreadable-record"),
            "{shown}"
        );
    }
    for new in [new("elsewhere"), undo_of("abort", &land)] {
        let why = log.begin(new, &keep_all).map(drop).unwrap_err();
        assert!(why.to_string().contains("torn0000"), "{why:#}");
        assert_eq!(kind_of(&why), Some(RefusalKind::UnreadableLogEntry));
    }
    assert_eq!(log.discard_unreadable("elsewhere").unwrap().len(), 3);
    assert_eq!(open_ids(&log), std::slice::from_ref(&land));
    finished(&log, undo_of("abort", &land));
}

/// This text is what every release, older and newer, judges an entry by. A
/// change to it is no change of version: it must not be made.
#[test]
fn the_head_of_a_file_and_of_a_part_has_the_shape_no_version_may_change() {
    let head = r#"{
  "head": {
    "version": 3,
    "release": "1.2.3",
    "id": "0000000000001-a",
    "created_ms": 1,
    "workspaces": [
      "ww"
    ],
    "takes_back": null,
    "stands": "open"
  },
"#;
    let tmp = crate::tempdir().unwrap();
    let mut entry = begin(&log_in(tmp.path()), new("land")).entry().clone();
    entry.head = Head {
        version: 3,
        release: "1.2.3".to_owned(),
        id: "0000000000001-a".to_owned(),
        created_ms: 1,
        workspaces: vec!["ww".to_owned()],
        takes_back: None,
        stands: Stands::Open,
    };
    let file = String::from_utf8(to_bytes(&entry).unwrap()).unwrap();
    assert!(file.starts_with(head), "{file}");
    let part = entry.part("a").render();
    assert!(part.starts_with(head), "{part}");
    for (stands, text) in [
        (Stands::Stopped, "\"stopped\""),
        (Stands::Ended, "\"ended\""),
    ] {
        assert_eq!(serde_json::to_string(&stands).unwrap(), text);
    }
}

#[test]
fn an_ended_entry_of_another_version_blocks_nothing_and_goes_with_age() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let undone = ended(log.begin_at(DAY, new("land"), Vec::new()).unwrap());
    let undo = of_a_later_version(&log, 2 * DAY, "land", Stands::Ended, Some(&undone));
    assert!(open_ids(&log).is_empty());
    let state = |id: &str| log.states().unwrap()[id].clone();
    assert_eq!(state(&undone), State::TakenBack { by: undo.clone() });
    assert_eq!(state(&undo), State::Ended);
    ended(log.begin_at(50 * DAY, new("land"), Vec::new()).unwrap());

    let refusals = [
        log.begin(undo_of("undo", &undo), &keep_all).map(drop),
        log.resume(&undo).map(drop),
        log.entry(&undo).map(drop),
    ];
    for why in refusals {
        let why = why.unwrap_err().to_string();
        assert!(why.contains("rwv 9.9.9 wrote it, in version 6"), "{why}");
        assert!(!why.contains("not finished"), "{why}");
    }
    assert!(log.discard_unreadable("land").unwrap().is_empty());
    let stays = log.prune_at(60 * DAY, &|head| head.id != undone).unwrap();
    assert!(stays.is_empty(), "its target would read as not taken back");
    assert_eq!(log.prune_at(60 * DAY, &keep_all).unwrap(), [undone, undo]);
}

#[test]
fn an_open_entry_of_another_version_blocks_its_own_workspaces_only() {
    for stands in [Stands::Open, Stands::Stopped] {
        let tmp = crate::tempdir().unwrap();
        let log = log_in(tmp.path());
        let other = of_a_later_version(&log, 1, "ww", stands, None);
        let elsewhere = of_a_later_version(&log, 2, "third", stands, None);
        finished(&log, new("another"));
        for new in [new("ww"), new("beside"), undo_of("abort", &other)] {
            let why = log.begin(new, &keep_all).map(drop).unwrap_err().to_string();
            assert!(why.contains("rwv 9.9.9 wrote it, in version 6"), "{why}");
            assert!(why.contains("abort --discard-unreadable-record"), "{why}");
        }
        assert_eq!(log.open_entries().unwrap().len(), 2);
        assert!(log
            .prune_at(u64::MAX, &|head| head.id == other)
            .unwrap()
            .is_empty());

        assert!(log.discard_unreadable("another").unwrap().is_empty());
        assert_eq!(log.discard_unreadable("ww").unwrap(), [log.file_of(&other)]);
        assert!(log.file_of(&elsewhere).exists());
        finished(&log, new("ww"));
    }
}

#[test]
fn an_abort_of_another_version_is_the_open_one_and_discarding_it_leaves_what_it_took_back() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let land = begin(&log, new("land")).entry().head.id.clone();
    let abort = of_a_later_version(&log, 1, "land", Stands::Open, Some(&land));
    let state = |id: &str| log.states().unwrap()[id].clone();
    assert_eq!(state(&land), State::GoingBack { by: abort.clone() });
    assert_eq!(log.open_entries().unwrap().len(), 1);
    assert_eq!(
        log.discard_unreadable("land").unwrap(),
        [log.file_of(&abort)]
    );
    assert_eq!(state(&land), State::Open);
    finished(&log, undo_of("abort", &land));

    let land = of_a_later_version(&log, 2, "both", Stands::Stopped, None);
    let abort = of_a_later_version(&log, 3, "both", Stands::Open, Some(&land));
    let files = [log.file_of(&abort), log.file_of(&land)];
    assert_eq!(log.discard_unreadable("both").unwrap(), files);
}

#[test]
fn a_part_of_another_version_is_named_with_its_release_and_not_written() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let id = of_a_later_version(&log, 1, "ww", Stands::Ended, None);
    let text = std::fs::read_to_string(log.file_of(&id)).unwrap();
    std::fs::remove_file(log.file_of(&id)).unwrap();
    let again = log.write_again(&[(id.clone(), text)]).unwrap();
    assert!(again.ids.is_empty());
    let why = &again.not[&id];
    assert!(why.contains("rwv 9.9.9 wrote it, in version 6"), "{why}");
}

#[test]
fn a_file_whose_count_and_rounds_or_name_and_id_disagree_is_no_entry() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let mut writing = begin(&log, new("land"));
    writing.record(every_kind()).unwrap();
    let file = log.file_of(&writing.entry().head.id);
    let mut entry: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let disagree = [
        (1, "open"),
        (1, "ended"),
        (2, "ended"),
        (0, "ended"),
        (0, "stopped"),
    ];
    for (written, stands) in disagree {
        entry["written"] = written.into();
        entry["head"]["stands"] = stands.into();
        std::fs::write(&file, entry.to_string()).unwrap();
        let unreadable = log.entries().unwrap().1;
        assert_eq!(unreadable[0].why.head, None, "such a head is not believed");
    }
    entry["written"] = 0.into();
    entry["head"]["stands"] = "open".into();
    std::fs::write(&file, entry.to_string()).unwrap();
    assert_eq!(entries(&log).len(), 1);
    std::fs::rename(&file, log.file_of("another")).unwrap();
    assert!(matches!(log.list().unwrap()[0].read, Read::Unreadable(_)));
}

#[test]
fn a_file_with_no_head_to_read_is_never_pruned() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    ended(log.begin_at(5 * DAY, new("old"), Vec::new()).unwrap());
    ended(log.begin_at(100 * DAY, new("new"), Vec::new()).unwrap());
    torn_files(&log);
    let unreadable = log.entries().unwrap().1;
    assert_eq!(unreadable.len(), 3);
    assert!(log.entry("0000000000001-torn0000").is_err());
    let removed = log.prune_at(100 * DAY, &keep_all).unwrap();
    assert_eq!(removed.len(), 1);
    assert!(unreadable.iter().all(|u| u.file.exists()));
    assert_eq!(std::fs::read_dir(&log.dir).unwrap().count(), 4);
}

#[test]
fn pruning_removes_old_finished_entries_and_keeps_recent_ones() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    ended(log.begin_at(DAY, new("old"), Vec::new()).unwrap());
    ended(log.begin_at(40 * DAY, new("mid"), Vec::new()).unwrap());
    log.begin_at(60 * DAY, new("recent"), Vec::new()).unwrap();
    let removed = log.prune_at(60 * DAY + DAY, &keep_all).unwrap();
    assert_eq!(removed.len(), 1);
    let left: Vec<_> = entries(&log).into_iter().map(|e| e.verb).collect();
    assert_eq!(left, vec!["mid", "recent"]);
}

#[test]
fn an_unfinished_entry_is_never_pruned_nor_what_it_takes_back() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    ended(log.begin_at(DAY, new("first"), Vec::new()).unwrap());
    let undone = ended(log.begin_at(2 * DAY, new("undone"), Vec::new()).unwrap());
    log.begin_at(3 * DAY, new("open"), Vec::new()).unwrap();
    let mut stopped = log.begin_at(4 * DAY, new("stopped"), Vec::new()).unwrap();
    stopped.end_round(at_a_stop()).unwrap();
    log.begin_at(5 * DAY, undo_of("undo", &undone), Vec::new())
        .unwrap();
    let removed = log.prune_at(200 * DAY, &keep_all).unwrap();
    assert_eq!(removed.len(), 1);
    let left: Vec<_> = entries(&log).into_iter().map(|e| e.verb).collect();
    assert_eq!(left, ["undone", "open", "stopped", "undo"]);
}

#[test]
fn an_entry_the_caller_refuses_to_let_go_is_kept() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    ended(log.begin_at(DAY, new("reached"), Vec::new()).unwrap());
    ended(log.begin_at(2 * DAY, new("free"), Vec::new()).unwrap());
    ended(log.begin_at(3 * DAY, new("also free"), Vec::new()).unwrap());
    let asked = std::cell::RefCell::new(Vec::new());
    let removed = log
        .prune_at(200 * DAY, &|e| {
            asked.borrow_mut().push(e.id.clone());
            e.workspaces != ["reached"]
        })
        .unwrap();
    assert_eq!(removed.len(), 2);
    let left: Vec<_> = entries(&log).into_iter().map(|e| e.verb).collect();
    assert_eq!(left, vec!["reached"]);
    assert_eq!(asked.borrow().len(), 3);
}

#[test]
fn an_entry_that_is_not_old_enough_is_not_asked_about() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    ended(log.begin_at(10 * DAY, new("young"), Vec::new()).unwrap());
    let removed = log
        .prune_at(11 * DAY, &|_| panic!("asked about an entry that stays"))
        .unwrap();
    assert!(removed.is_empty());
}

#[test]
fn an_undo_goes_only_with_or_after_the_entry_it_takes_back() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let e = ended(log.begin_at(DAY, new("land"), Vec::new()).unwrap());
    ended(
        log.begin_at(2 * DAY, undo_of("undo", &e), Vec::new())
            .unwrap(),
    );
    let removed = log
        .prune_at(200 * DAY, &|head| head.workspaces != ["land"])
        .unwrap();
    assert!(
        removed.is_empty(),
        "the undo went and the land read as done again"
    );
    assert!(matches!(log.states().unwrap()[&e], State::TakenBack { .. }));
    let removed = log.prune_at(200 * DAY, &keep_all).unwrap();
    assert_eq!(removed.len(), 2);
    assert!(entries(&log).is_empty());
}

/// A later release adds kinds of change and of end without another version.
#[test]
fn an_entry_that_holds_a_kind_this_release_does_not_know_is_not_read_without_it() {
    let known = ["\"kind\": \"whole\"", "\"kind\": \"rewritten\""];
    for (known, stands) in known.into_iter().flat_map(|k| [(k, "ended"), (k, "open")]) {
        let tmp = crate::tempdir().unwrap();
        let log = log_in(tmp.path());
        let mut writing = begin(&log, new("land"));
        writing.record(every_kind()).unwrap();
        writing.end_round(Ends::Whole).unwrap();
        let id = writing.entry().head.id.clone();
        drop(writing);
        let file = log.file_of(&id);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains(known), "{text}");
        let text = text.replacen(known, "\"kind\": \"made-up\"", 1);
        let text = text.replacen(
            "\"stands\": \"ended\"",
            &format!("\"stands\": \"{stands}\""),
            1,
        );
        std::fs::write(&file, text).unwrap();

        let why = log.entry(&id).unwrap_err().to_string();
        assert!(why.contains(&id) && why.contains("made-up"), "{why}");
        assert!(!why.contains("not whole"), "{why}");
        let begun = log.begin(new("land"), &keep_all).map(drop);
        match stands {
            "ended" => begun.unwrap(),
            _ => {
                let why = begun.unwrap_err().to_string();
                assert!(why.contains(&id) && why.contains("not finished"), "{why}");
            }
        }
    }
}

#[test]
fn an_abort_takes_away_only_the_entry_of_its_own_verb_and_workspace() {
    let tmp = crate::tempdir().unwrap();
    let log = Log::at(tmp.path().join("log"));
    for (verb, workspace) in [("adopt", "here"), ("adopt", "there"), ("clone", "here")] {
        let of_it = New {
            who: Who::this_process(workspace),
            ..new(verb)
        };
        log.add_not_undone(of_it, "why").unwrap();
    }
    let left = || {
        let entries = entries(&log).into_iter();
        let mut left: Vec<_> = entries.map(|e| (e.verb, e.who.workspace)).collect();
        left.sort();
        left
    };
    let pair = |verb: &str, workspace: &str| (verb.to_owned(), workspace.to_owned());

    log.drop_not_undone(("adopt", "here"), now_ms() + DAY)
        .unwrap();
    assert_eq!(left().len(), 3, "each is older than the operation");
    log.drop_not_undone(("adopt", "here"), 0).unwrap();
    assert_eq!(left(), [pair("adopt", "there"), pair("clone", "here")]);
}
