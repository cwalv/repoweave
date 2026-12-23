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
        repos: vec![("a".to_owned(), "op-a0".to_owned())],
        captures: Vec::new(),
        waits_on: Vec::new(),
    }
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
fn an_entry_carries_several_repos_checkouts_and_captures_it_does_not_interpret() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let mut n = new("land");
    n.repos.push(("b".to_owned(), "op-b0".to_owned()));
    n.captures = vec![
        Capture {
            checkout: "ww1/a".into(),
            path: "x/y".into(),
            hash: "h1".into(),
        },
        Capture {
            checkout: "ww2/a".into(),
            path: "x/y".into(),
            hash: "h2".into(),
        },
    ];
    let mut writing = log.begin(n).unwrap();
    let id = writing.entry().id.clone();
    assert!(log.entry(&id).unwrap().repos[1].ops.is_empty());
    writing.add_ops("a", &["op-a1".to_owned()]).unwrap();
    writing.add_repo("c", "op-c0").unwrap();
    writing.add_ops("b", &["op-b1".to_owned()]).unwrap();
    let mid = log.entry(&id).unwrap();
    assert_eq!(mid.state, State::Open);
    assert_eq!(mid.repos.len(), 3);
    assert_eq!(mid.repos[0].ops, vec!["op-a1"]);
    assert!(mid.repos[2].ops.is_empty());
    assert_eq!(mid.captures.len(), 2);
    assert!(writing.add_ops("nope", &["x".to_owned()]).is_err());
    for repo in ["a", "b", "c"] {
        writing.finish_repo(repo).unwrap();
    }
    writing.finish().unwrap();
    let done = log.entry(&id).unwrap();
    assert_eq!(done.state, State::Done);
    assert!(done.repos.iter().all(|r| r.finished));
}

#[test]
fn an_entry_is_on_disk_before_any_repo_completes_and_resumes_open() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let id = log.begin(new("sync")).unwrap().entry().id.clone();
    let mut again = log.resume(&id).unwrap();
    again.finish_repo("a").unwrap();
    again.finish().unwrap();
    assert!(log.resume(&id).is_err());
}

#[test]
fn entries_written_on_the_same_heads_make_two_heads_and_both_stand() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let root = log.begin(new("root")).unwrap().entry().id.clone();
    let heads = log.heads().unwrap();
    assert_eq!(heads, vec![root.clone()]);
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
    let mut want = vec![a.clone(), b.clone()];
    want.sort();
    assert_eq!(now, want);
    let merged = log.begin(new("c")).unwrap();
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
            log.begin(new(&format!("{role}-{i}")))
                .unwrap()
                .finish()
                .unwrap();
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
    let listed = log.list().unwrap();
    assert_eq!(listed.len(), WRITERS * EACH);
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
    assert!(entries.iter().all(|e| e.state == State::Done));
    let ids: std::collections::BTreeSet<_> = entries.iter().map(|e| e.id.as_str()).collect();
    assert!(entries
        .iter()
        .flat_map(|e| &e.parents)
        .all(|p| ids.contains(p.as_str())));
}

#[test]
fn an_open_entry_whose_process_is_dead_reads_as_open() {
    const NAME: &str = "oplog::tests::an_open_entry_whose_process_is_dead_reads_as_open";
    if std::env::var(ROLE).is_ok() {
        let dir = PathBuf::from(std::env::var(DIR).unwrap());
        let mut writing = log_in(&dir).begin(new("land")).unwrap();
        writing.add_ops("a", &["op-a1".to_owned()]).unwrap();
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
    assert_eq!(open[0].state, State::Open);
    assert!(open[0].holder_gone());
    assert_eq!(open[0].repos[0].ops, vec!["op-a1"]);
    assert!(!open[0].repos[0].finished);
    let mine = log.begin(new("live")).unwrap();
    assert!(!mine.entry().holder_gone());
    assert_eq!(log.open_entries().unwrap().len(), 2);
    assert_eq!(log.prune().unwrap(), Vec::<String>::new());
}

fn unreadable_files(log: &Log) {
    std::fs::create_dir_all(&log.dir).unwrap();
    std::fs::write(
        log.dir.join("0000000000001-torn0000.json"),
        b"{\"version\": 1, \"id\": \"x",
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
    let old = log.begin_at(5 * DAY, new("old")).unwrap();
    old.finish().unwrap();
    log.begin_at(100 * DAY, new("new"))
        .unwrap()
        .finish()
        .unwrap();
    let removed = log.prune_at(100 * DAY).unwrap();
    assert_eq!(removed.len(), 1);
    assert!(log.dir.join("0000000000001-torn0000.json").exists());
    assert!(log.dir.join("0000000000002-future00.json").exists());
    log.begin(new("current")).unwrap();
    assert_eq!(std::fs::read_dir(&log.dir).unwrap().count(), 4);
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
    let kept = log
        .begin_at(60 * DAY, new("recent"))
        .unwrap()
        .entry()
        .id
        .clone();
    let removed = log.prune_at(60 * DAY + DAY).unwrap();
    assert_eq!(removed.len(), 1);
    let left: Vec<_> = log.entries().unwrap().into_iter().map(|e| e.verb).collect();
    assert_eq!(left, vec!["mid", "recent"]);
    assert!(log.entry(&kept).is_ok());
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
    let still_open = log.begin_at(3 * DAY, new("open1")).unwrap();
    let mut second = log.begin_at(4 * DAY, new("open2")).unwrap();
    second.add_ops("a", &["x".to_owned()]).unwrap();
    let removed = log.prune_at(200 * DAY).unwrap();
    assert_eq!(removed.len(), 1);
    let left: Vec<_> = log.entries().unwrap().into_iter().map(|e| e.verb).collect();
    assert_eq!(left, vec!["last-done", "open1", "open2"]);
    drop(still_open);
}

#[test]
fn a_reverted_entry_names_what_reverted_it_once() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let id = log.begin(new("land")).unwrap().finish().unwrap().id;
    log.mark_reverted(&id, "undo-1").unwrap();
    assert_eq!(
        log.entry(&id).unwrap().state,
        State::Reverted {
            by: "undo-1".into()
        }
    );
    assert!(log.mark_reverted(&id, "undo-2").is_err());
}

#[test]
fn operations_added_one_at_a_time_and_in_a_batch_read_back_in_order() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let mut writing = log.begin(new("land")).unwrap();
    let id = writing.entry().id.clone();
    let ids = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    writing.add_ops("a", &ids(&["o1"])).unwrap();
    writing.add_ops("a", &ids(&["o2", "o3"])).unwrap();
    writing.add_ops("a", &ids(&["o4"])).unwrap();
    let read = log.entry(&id).unwrap();
    assert_eq!(read.repos[0].ops, ids(&["o1", "o2", "o3", "o4"]));
    assert_eq!(read.repos[0].before, "op-a0");
}

#[test]
fn a_repo_with_operations_and_no_finished_mark_reads_as_unfinished() {
    let tmp = crate::tempdir().unwrap();
    let log = log_in(tmp.path());
    let mut writing = log.begin(new("land")).unwrap();
    let id = writing.entry().id.clone();
    writing.add_ops("a", &["o1".to_owned()]).unwrap();
    assert!(!log.entry(&id).unwrap().repos[0].finished);
    writing.finish_repo("a").unwrap();
    assert!(log.entry(&id).unwrap().repos[0].finished);
}
