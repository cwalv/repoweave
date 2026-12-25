//! What a write leaves when something else moves, holds or fails part of it,
//! and what the next open makes of a write killed at each of its steps.

use super::change::{Edits, NotWritten, StoreChange};
use super::engine::{jj_id, Session, Settle};
use super::hold::Hold;
use super::present::head::{self, RefMove};
use super::write::{named_in_the_way, Said};
use super::{gix_at, jj_vcs, pending};
use crate::vcs::{CommitId, On, RawRefName, VcsError, Why};
use jj_lib::repo::Repo as _;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The step a child process dies at, and what it was started to do.
const DIE_AT: &str = "RWV_TEST_DIE_AT";
const PART: &str = "RWV_TEST_PART";

/// Every step of a write, and whether a kill there is finished by the next
/// open; before that it is put back.
pub(super) const STEPS: [(&str, bool); 9] = [
    ("store-checked", false),
    ("store-noted", false),
    ("store-files", false),
    ("store-index", false),
    ("store-recorded", false),
    ("store-marked", true),
    ("store-refs", true),
    ("store-head", true),
    ("store-published", true),
];

type Meanwhile = (String, Box<dyn FnOnce() -> Result<(), VcsError>>);

thread_local! {
    static MEANWHILE: RefCell<Vec<Meanwhile>> = const { RefCell::new(Vec::new()) };
    static PASSED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn at_step(name: &str) -> Result<(), VcsError> {
    let pass = PASSED.with_borrow_mut(|all| {
        all.push(name.to_owned());
        all.iter().filter(|passed| *passed == name).count()
    });
    if std::env::var(DIE_AT).is_ok_and(|at| at == name || at == format!("{name}#{pass}")) {
        die();
    }
    let due = MEANWHILE.with_borrow_mut(|all| {
        let n = all.iter().position(|(at, _)| at == name)?;
        Some(all.remove(n).1)
    });
    due.map_or(Ok(()), |run| run())
}

/// The steps this thread has passed, in order; one passed twice stands twice.
pub(super) fn passed() -> Vec<String> {
    PASSED.with_borrow(Clone::clone)
}

/// Every file under `dir`, the store's among them, by its content.
pub(super) fn everything(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(at) = dirs.pop() {
        for entry in std::fs::read_dir(&at).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => dirs.push(path),
                false => {
                    let content = std::fs::read(&path).unwrap();
                    found.insert(path, content);
                }
            }
        }
    }
    found
}

#[cfg(unix)]
fn die() -> ! {
    use nix::sys::signal::{kill, Signal};
    kill(nix::unistd::getpid(), Signal::SIGKILL).unwrap();
    loop {
        std::thread::park();
    }
}

#[cfg(not(unix))]
fn die() -> ! {
    std::process::abort()
}

/// Have the next write on this thread do `what` when it comes to `step`; an
/// error fails the write there.
pub(super) fn meanwhile(step: &str, what: impl FnOnce() -> Result<(), VcsError> + 'static) {
    MEANWHILE.with_borrow_mut(|all| all.push((step.to_owned(), Box::new(what))));
}

/// What this process was started to do by [`killed_at`], in a test run again.
pub(super) fn part() -> Option<serde_json::Value> {
    let text = std::env::var(PART).ok()?;
    Some(serde_json::from_str(&text).unwrap())
}

/// Run the test `test` again in a process of its own, there to do `part` and
/// be killed at `step`, or where it is `<step>#<n>` the nth time it comes there.
pub(super) fn killed_at(step: &str, test: &str, part: &serde_json::Value) {
    assert!(comes_to(step, test, part), "nothing was killed at {step}");
}

/// [`killed_at`], and whether the test came to `step`.
pub(super) fn comes_to(step: &str, test: &str, part: &serde_json::Value) -> bool {
    run_to(step, test, part).0
}

/// [`comes_to`], and what was said by then.
pub(super) fn run_to(step: &str, test: &str, part: &serde_json::Value) -> (bool, String) {
    let out = crate::test_env::command(std::env::current_exe().unwrap())
        .args([test, "--exact", "--nocapture"])
        .env(DIE_AT, step)
        .env(PART, part.to_string())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!said.contains("panicked"), "at {step}: {said}");
    (!out.status.success(), said.into_owned())
}

const FILES: [&str; 3] = ["a", "dir/b", "z"];

/// A checkout on `main` at `old`, and `next`, a commit on it that changes three
/// files and adds one.
struct Fixture {
    _root: tempfile::TempDir,
    dir: PathBuf,
    old: CommitId,
    next: CommitId,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = crate::test_env::command("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?}: {said}");
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

fn put(dir: &Path, path: &str, text: &str) {
    let at = dir.join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, text).unwrap();
}

fn id(dir: &Path, name: &str) -> CommitId {
    CommitId::parse(&git(dir, &["rev-parse", name])).unwrap()
}

fn on_main(tip: &CommitId) -> On {
    On::Branch {
        name: RawRefName::new("main"),
        tip: Some(tip.clone()),
    }
}

impl Fixture {
    fn new() -> Self {
        let root = crate::tempdir().unwrap();
        let dir = root.path().canonical();
        git(&dir, &["init", "-q", "-b", "main"]);
        for path in FILES.into_iter().chain(["mine"]) {
            put(&dir, path, "old\n");
        }
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "old"]);
        let old = id(&dir, "main");
        for path in FILES.into_iter().chain(["new/c"]) {
            put(&dir, path, "next\n");
        }
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "next"]);
        let next = id(&dir, "main");
        git(&dir, &["update-ref", "refs/heads/next", next.as_str()]);
        git(&dir, &["reset", "-q", "--hard", old.as_str()]);
        Self {
            _root: root,
            dir,
            old,
            next,
        }
    }

    fn moves(&self) -> Vec<RefMove> {
        let main = RawRefName::new("main");
        vec![RefMove::branch(&main, Some(&self.old), Some(&self.next))]
    }

    fn advance(&self) -> Result<(), VcsError> {
        self.advance_with(Edits::Carried)
    }

    fn advance_with(&self, edits: Edits) -> Result<(), VcsError> {
        let settle = Settle {
            moves: self.moves(),
            message: Some("advance".to_owned()),
            edits,
            ..Settle::at(on_main(&self.next))
        };
        Session::open(&self.dir)?.settle(settle, Said::of("rwv: advance"))
    }

    fn stands(&self) -> Vec<String> {
        let mut all = vec![
            git(&self.dir, &["for-each-ref", "refs/heads"]),
            git(&self.dir, &["symbolic-ref", "HEAD"]),
            git(&self.dir, &["ls-files", "--stage"]),
            git(&self.dir, &["status", "--porcelain"]),
        ];
        let read = |path| std::fs::read_to_string(self.dir.join(path)).unwrap_or_default();
        all.extend(["a", "dir/b", "z", "mine", "new/c"].map(read));
        all
    }

    fn lock(&self) -> PathBuf {
        self.dir.join(".git/index.lock")
    }
}

/// Fail where `run` is not done in a minute, as one that waits for itself never
/// is.
#[cfg(unix)]
pub(super) fn in_time<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || done.send(run()));
    ended
        .recv_timeout(Duration::from_secs(60))
        .expect("it ends within a minute")
}

/// A shell command that has this test, run again, write to the store at `dir`
/// and leave in `out` what came of it. The first process to come to it runs it
/// and no other does: what it starts may run the hook or filter it stands in.
#[cfg(unix)]
fn writing_rwv(test: &str, dir: &Path, out: &Path) -> String {
    let part = serde_json::json!({"dir": dir, "out": out}).to_string();
    let exe = std::env::current_exe().unwrap();
    format!(
        "if mkdir '{}' 2>/dev/null; then {PART}='{part}' '{}' 'jj::write_tests::{test}' --exact >'{}' 2>&1; fi",
        out.with_extension("ran").display(),
        exe.display(),
        out.with_extension("log").display()
    )
}

#[cfg(unix)]
fn write_as_a_program(part: &serde_json::Value) {
    let dir = Path::new(part["dir"].as_str().unwrap());
    let said = match Session::open(dir) {
        Ok(_) => "it was let in".to_owned(),
        Err(e) => format!("{e:#}"),
    };
    std::fs::write(part["out"].as_str().unwrap(), said).unwrap();
}

#[cfg(unix)]
fn assert_refused_by_its_caller(out: &Path, dir: &Path) {
    let said = std::fs::read_to_string(out).expect("the program ran");
    assert!(said.contains(&std::process::id().to_string()), "{said}");
    assert!(
        crate::spelled::names_path(&said, &dir.join(".git")),
        "{said}"
    );
}

#[cfg(unix)]
#[test]
fn an_rwv_a_filter_starts_under_the_locks_refuses_and_the_write_is_done() {
    if let Some(part) = part() {
        return write_as_a_program(&part);
    }
    let test = "an_rwv_a_filter_starts_under_the_locks_refuses_and_the_write_is_done";
    for direction in ["smudge", "clean"] {
        let f = Fixture::new();
        std::fs::write(f.dir.join(".git/info/attributes"), "a filter=asks\n").unwrap();
        let out = f.dir.join(".git/said");
        let asks = format!("{}; cat", writing_rwv(test, &f.dir, &out));
        git(
            &f.dir,
            &["config", &format!("filter.asks.{direction}"), &asks],
        );
        put(&f.dir, "a", "old\n");
        let dir = f.dir.clone();
        in_time(move || {
            let repo = gix_at(&dir).unwrap();
            let hold = pending::enter(&repo).unwrap();
            let repo = gix_at(&dir).unwrap();
            let (mut filters, _) = repo.filter_pipeline(None).unwrap();
            let _ = filters
                .convert_to_worktree(b"next\n", "a".into(), Default::default())
                .map(|out| std::io::copy(&mut { out }, &mut std::io::sink()));
            let state = super::present::index::open(&repo).unwrap();
            let mut files = super::present::index::Files::of(&repo, &state).unwrap();
            files.entry("a").unwrap();
            drop(hold);
        });
        assert_refused_by_its_caller(&out, &f.dir);
        assert!(super::hold::told().is_none(), "nothing is held");
        f.advance().unwrap();
        assert_eq!(id(&f.dir, "HEAD"), f.next);
    }
}

#[cfg(unix)]
#[test]
fn an_rwv_a_merge_driver_starts_under_the_locks_refuses_and_the_merge_is_done() {
    use super::present::merges::{Merged, Merger};
    use jj_lib::repo::Repo as _;
    if let Some(part) = part() {
        return write_as_a_program(&part);
    }
    let test = "an_rwv_a_merge_driver_starts_under_the_locks_refuses_and_the_merge_is_done";
    let f = Fixture::new();
    std::fs::write(f.dir.join(".git/info/attributes"), "a merge=asks\n").unwrap();
    put(&f.dir, "a", "mine\n");
    git(&f.dir, &["commit", "-qam", "mine"]);
    let out = f.dir.join(".git/said");
    let asks = format!("{}; echo merged > %A", writing_rwv(test, &f.dir, &out));
    git(&f.dir, &["config", "merge.asks.driver", &asks]);
    let versions = ["main~1", "main", "next"].map(|at| {
        let text = git(&f.dir, &["rev-parse", &format!("{at}:a")]);
        let text = gix::ObjectId::from_hex(text.as_bytes()).unwrap();
        Some((gix::index::entry::Mode::FILE, text))
    });
    let (dir, main) = (f.dir.clone(), id(&f.dir, "main"));
    let merged = in_time(move || {
        let session = Session::open(&dir).unwrap();
        let texts = session.repo.store().merge_options();
        let mut merger = Merger::new(&session.git, &main, texts).unwrap();
        merger.file("a", versions).unwrap()
    });
    let Some(Merged::Clean((_, merged))) = merged else {
        panic!("the driver merged it")
    };
    assert_eq!(git(&f.dir, &["show", &merged.to_string()]), "merged");
    assert_refused_by_its_caller(&out, &f.dir);
}

/// The hook `name` of `f`, running an rwv that writes to its store and a git
/// that commits, and where the first says what came of it. A commit that fails
/// says why in place of that, since git and rwv let such a hook's failure be.
#[cfg(unix)]
fn writing_hook(f: &Fixture, test: &str, name: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let hook = f.dir.join(".git/hooks").join(name);
    let out = f.dir.join(".git/said");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let text = format!(
        "#!/bin/sh\nmkdir '{}' 2>/dev/null || exit 0\nunset GIT_DIR GIT_INDEX_FILE\n{}\nwhy=$(git -c user.name='{}' -c user.email='{}' commit -q --allow-empty -m hook 2>&1) || echo \"the hook's commit failed: $why\" >'{}'\n",
        out.with_extension("hook").display(),
        writing_rwv(test, &f.dir, &out),
        crate::test_env::TEST_IDENTITY.0,
        crate::test_env::TEST_IDENTITY.1,
        out.display()
    );
    std::fs::write(&hook, text).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    out
}

#[cfg(unix)]
#[test]
fn a_hook_after_a_commit_or_a_move_writes_to_the_store_with_rwv_and_git() {
    use crate::vcs::{BringTo, CommitWhat, MoveWarrant};
    if let Some(part) = part() {
        return write_as_a_program(&part);
    }
    let test = "a_hook_after_a_commit_or_a_move_writes_to_the_store_with_rwv_and_git";
    for name in ["post-commit", "post-merge"] {
        let f = Fixture::new();
        put(&f.dir, "mine", "mine\n");
        let said = writing_hook(&f, test, name);
        let (dir, next) = (f.dir.clone(), f.next.clone());
        in_time(move || {
            let checkout = jj_vcs().open(&dir).unwrap();
            let seen = checkout.view().unwrap();
            if name == "post-commit" {
                let all = CommitWhat::AllEdits;
                checkout.commit(&seen, all, "mine", &[], None).unwrap();
            } else {
                let to = BringTo::Advance {
                    to: next,
                    warrant: MoveWarrant::FastForward,
                };
                let plan = checkout.plan_bring(&seen, to).unwrap();
                checkout.bring(plan, None).unwrap();
            }
        });
        let said = std::fs::read_to_string(said).expect("the hook ran");
        assert_eq!(said, "it was let in", "{name}");
        let subjects = git(&f.dir, &["log", "--format=%s"]);
        assert_eq!(subjects.lines().next(), Some("hook"), "{name}");
    }
}

trait Canonical {
    fn canonical(&self) -> PathBuf;
}

impl Canonical for Path {
    fn canonical(&self) -> PathBuf {
        crate::path_spelling::CanonicalPath::of(self).into_path_buf()
    }
}

fn refused(e: &VcsError) -> Option<&Why> {
    e.why()
}

#[test]
fn a_write_that_fails_at_any_step_leaves_nothing_behind() {
    for (step, _) in STEPS
        .into_iter()
        .filter(|(step, _)| *step != "store-published")
    {
        let f = Fixture::new();
        put(&f.dir, "mine", "mine\n");
        let before = f.stands();
        meanwhile(step, || Err(super::failed("write", "the disk is full")));
        let e = f.advance().unwrap_err();
        assert!(
            format!("{e:#}").contains("the disk is full"),
            "{step}: {e:#}"
        );
        assert_eq!(f.stands(), before, "at {step}");
        let git_dir = f.dir.join(".git");
        for left in [
            "rwv-store-writing",
            "rwv-store-old",
            "index.lock",
            "HEAD.lock",
        ] {
            assert!(!git_dir.join(left).exists(), "{left}, at {step}");
        }
        jj_vcs().open(&f.dir).unwrap();
        assert_eq!(f.stands(), before, "opened after {step}");
        f.advance().unwrap();
        assert_eq!(git(&f.dir, &["status", "--porcelain"]), " M mine");
        assert_eq!(id(&f.dir, "HEAD"), f.next);
    }
}

#[cfg(unix)]
#[test]
fn a_write_that_cannot_be_put_back_says_where_and_is_by_the_next_open() {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = |at: &Path, mode| {
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let f = Fixture::new();
    let before = f.stands();
    let dir = f.dir.join("dir");
    let locked = dir.clone();
    meanwhile("store-index", move || {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        Err(super::failed("write", "the disk is full"))
    });
    let said = format!("{:#}", f.advance().unwrap_err());
    assert!(said.contains("dir/b"), "{said}");
    assert!(f.dir.join(".git/rwv-store-writing").exists());
    mode(&dir, 0o755);
    jj_vcs().open(&f.dir).unwrap();
    assert_eq!(f.stands(), before);
    assert!(!f.dir.join(".git/rwv-store-writing").exists());
}

#[test]
fn a_branch_moved_under_the_locks_is_left_and_the_files_are_put_back() {
    let f = Fixture::new();
    let elsewhere = git(&f.dir, &["commit-tree", "-m", "else", "main^{tree}"]);
    let before = f.stands();
    let (dir, to) = (f.dir.clone(), elsewhere.clone());
    meanwhile("store-marked", move || {
        git(&dir, &["update-ref", "refs/heads/main", &to]);
        Ok(())
    });
    let e = f.advance().unwrap_err();
    assert_eq!(refused(&e), Some(&Why::Moved), "{e:#}");
    assert_eq!(id(&f.dir, "main").as_str(), elsewhere);
    git(&f.dir, &["update-ref", "refs/heads/main", f.old.as_str()]);
    assert_eq!(f.stands(), before);
}

#[test]
fn an_index_lock_someone_else_holds_refuses_the_write_and_stays() {
    let f = Fixture::new();
    let before = f.stands();
    std::fs::write(f.lock(), "git's").unwrap();
    let started = Instant::now();
    let e = f.advance().unwrap_err();
    assert!(matches!(refused(&e), Some(Why::Busy(_))), "{e:#}");
    assert!(crate::spelled::names_path(&format!("{e:#}"), &f.dir));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(std::fs::read_to_string(f.lock()).unwrap(), "git's");
    std::fs::remove_file(f.lock()).unwrap();
    assert_eq!(f.stands(), before);
}

#[test]
fn an_index_lock_made_since_a_kill_is_not_taken_for_the_killed_calls() {
    if let Some(dir) = part() {
        return advance_in(&dir);
    }
    let f = Fixture::new();
    f.killed(
        "an_index_lock_made_since_a_kill_is_not_taken_for_the_killed_calls",
        "store-files",
    );
    std::fs::remove_file(f.lock()).unwrap();
    std::fs::write(f.lock(), "git's").unwrap();
    let said = format!("{:#}", jj_vcs().open(&f.dir).map(drop).unwrap_err());
    assert!(said.contains("index.lock"), "{said}");
    assert_eq!(std::fs::read_to_string(f.lock()).unwrap(), "git's");
    std::fs::remove_file(f.lock()).unwrap();
    jj_vcs().open(&f.dir).unwrap();
    assert_eq!(git(&f.dir, &["status", "--porcelain"]), "");
    assert_eq!(id(&f.dir, "HEAD"), f.old);
}

fn advance_in(part: &serde_json::Value) {
    let text = |name: &str| part[name].as_str().unwrap().to_owned();
    let dir = PathBuf::from(text("dir"));
    let next = CommitId::parse(&text("next")).unwrap();
    let main = RawRefName::new("main");
    let settle = Settle {
        moves: vec![RefMove::branch(&main, Some(&id(&dir, "main")), Some(&next))],
        ..Settle::at(on_main(&next))
    };
    let mut session = Session::open(&dir).unwrap();
    session.settle(settle, Said::of("rwv: advance")).unwrap();
}

impl Fixture {
    fn killed(&self, test: &str, step: &str) {
        let part = serde_json::json!({"dir": self.dir, "next": self.next.as_str()});
        killed_at(step, &format!("jj::write_tests::{test}"), &part);
    }
}

#[test]
fn an_edit_made_since_a_kill_is_kept_whichever_way_the_write_goes() {
    if let Some(dir) = part() {
        return advance_in(&dir);
    }
    let test = "an_edit_made_since_a_kill_is_kept_whichever_way_the_write_goes";
    for (step, finished) in STEPS {
        let f = Fixture::new();
        f.killed(test, step);
        put(&f.dir, "z", "typed since\n");
        jj_vcs().open(&f.dir).unwrap();
        let at = if finished { &f.next } else { &f.old };
        assert_eq!(id(&f.dir, "HEAD"), *at, "after {step}");
        assert_eq!(
            git(&f.dir, &["status", "--porcelain"]),
            " M z",
            "after {step}"
        );
        let z = std::fs::read_to_string(f.dir.join("z")).unwrap();
        assert_eq!(z, "typed since\n", "after {step}");
    }
}

#[test]
fn a_write_cut_short_is_settled_though_the_stores_lock_file_is_gone() {
    if let Some(dir) = part() {
        return advance_in(&dir);
    }
    let f = Fixture::new();
    let test = "a_write_cut_short_is_settled_though_the_stores_lock_file_is_gone";
    f.killed(test, "store-marked");
    std::fs::remove_file(f.dir.join(".git/rwv-store.lock")).unwrap();
    let _ = std::fs::remove_file(f.lock());
    jj_vcs().open(&f.dir).unwrap();
    assert_eq!(id(&f.dir, "HEAD"), f.next);
    assert_eq!(git(&f.dir, &["status", "--porcelain"]), "");
}

/// Windows soon gives an ended process's number to another; this one's stands
/// for that.
#[test]
fn a_write_cut_short_is_told_of_though_another_process_has_the_dead_ones_number() {
    if let Some(dir) = part() {
        return advance_in(&dir);
    }
    let f = Fixture::new();
    let test = "a_write_cut_short_is_told_of_though_another_process_has_the_dead_ones_number";
    f.killed(test, "store-noted");
    let common_dir = f.dir.join(".git");
    let lock = f.dir.join(".git/rwv-store.lock");
    let said = std::fs::read_to_string(&lock).unwrap();
    let dead = said.lines().find(|line| line.starts_with("pid ")).unwrap();
    let taken = said.replace(dead, crate::liveness::holder_body().trim_end());
    assert_ne!(said, taken);
    std::fs::write(&lock, &taken).unwrap();
    let told = || pending::left(&common_dir).unwrap().is_some();
    assert!(told());

    let runs = std::fs::OpenOptions::new().write(true).open(&lock).unwrap();
    let runs = crate::liveness::Running::hold_open(runs, &lock).unwrap();
    assert!(!told(), "one that runs is told of as cut short");
    drop(runs);
    assert!(told());
}

#[test]
fn one_thread_takes_a_store_once_and_no_second_one() {
    let (f, other) = (Fixture::new(), Fixture::new());
    let store = |f: &Fixture| gix_at(&f.dir).unwrap();
    let held = Hold::take(&store(&f)).unwrap();
    assert!(Hold::take(&store(&f)).is_err());
    assert!(Hold::take(&store(&other)).is_err());
    assert!(Hold::try_take(&store(&f), || true).unwrap().is_none());
    let joined = Hold::standing(&store(&f)).unwrap();
    drop(held);
    assert!(
        Hold::standing(&store(&f)).is_some(),
        "the nested hold keeps it"
    );
    drop(joined);
    drop(Hold::take(&store(&other)).unwrap());
}

#[test]
fn a_session_opened_inside_another_shares_its_locks() {
    let f = Fixture::new();
    let outer = Session::open(&f.dir).unwrap();
    f.advance().unwrap();
    let git = gix_at(&f.dir).unwrap();
    assert!(Hold::standing(&git).is_some());
    drop(outer);
    assert!(Hold::standing(&git).is_none());
    assert_eq!(id(&f.dir, "HEAD"), f.next);
}

#[test]
fn a_write_waiting_for_an_index_lock_lets_others_have_the_store() {
    let f = Fixture::new();
    drop(Session::open(&f.dir).unwrap());
    std::fs::write(f.lock(), "git's").unwrap();
    std::thread::scope(|scope| {
        let write = scope.spawn(|| f.advance().map_err(|e| format!("{e:#}")));
        std::thread::sleep(Duration::from_millis(300));
        let started = Instant::now();
        drop(Hold::take(&gix_at(&f.dir).unwrap()).unwrap());
        assert!(started.elapsed() < Duration::from_millis(1000));
        assert!(!write.is_finished(), "the write is still trying");
        std::fs::remove_file(f.lock()).unwrap();
        write.join().unwrap().unwrap();
    });
    assert_eq!(id(&f.dir, "HEAD"), f.next);
}

#[test]
fn a_change_of_refs_alone_looks_at_no_checkout() {
    let f = Fixture::new();
    drop(Session::open(&f.dir).unwrap());
    put(&f.dir, "mine", "mine\n");
    std::fs::write(f.lock(), "git's").unwrap();
    let mut session = Session::of_store(&f.dir).unwrap();
    let wc = session.wc().unwrap().id().clone();
    let next = RawRefName::new("next");
    let moves = [RefMove::branch(&next, Some(&f.next), Some(&f.old))];
    let change = StoreChange::of_refs(&moves, &[]);
    session.write(&change, Said::of("rwv: move")).unwrap();
    assert_eq!(session.wc().unwrap().id(), &wc, "no snapshot was taken");
    assert_eq!(id(&f.dir, "next"), f.old);

    let stale = StoreChange::of_refs(&moves, &[]);
    let e = session.write(&stale, Said::of("rwv: move")).unwrap_err();
    assert!(matches!(e, NotWritten::Moved { .. }), "{e:?}");
}

#[test]
fn a_store_opened_to_be_read_is_not_written_and_not_waited_for() {
    let f = Fixture::new();
    drop(Session::open(&f.dir).unwrap());
    put(&f.dir, "mine", "mine\n");
    let heads = || {
        let at = f.dir.join(".jj/repo/op_heads/heads");
        let names = std::fs::read_dir(at).unwrap();
        names.map(|e| e.unwrap().file_name()).collect::<Vec<_>>()
    };
    let before = heads();
    std::thread::scope(|scope| {
        let held = Hold::take(&gix_at(&f.dir).unwrap()).unwrap();
        let read = scope.spawn(|| Session::to_read(&gix_at(&f.dir).unwrap()).map(drop));
        read.join().unwrap().unwrap();
        drop(held);
    });
    assert_eq!(heads(), before);
}

#[test]
fn refs_are_moved_with_their_reason_logged_and_no_checkout_looked_at() {
    let f = Fixture::new();
    let common_dir = f.dir.join(".git");
    let hold = pending::enter(&gix_at(&f.dir).unwrap()).unwrap();
    pending::write_refs(&hold, &f.moves(), "move").unwrap();
    drop(hold);
    assert_eq!(id(&f.dir, "main"), f.next);
    let log = std::fs::read_to_string(common_dir.join("logs/refs/heads/main")).unwrap();
    assert_eq!(log.trim_end().rsplit('\t').next(), Some("move"));
    assert!(head::on(&gix_at(&f.dir).unwrap()).unwrap() == on_main(&f.next));
}

/// Whatever writes the index: a file that does not hold its entry is shown as
/// edited, though it is as long as the entry and older than the index.
#[test]
fn an_index_never_calls_a_file_clean_that_does_not_hold_its_entry() {
    use super::present::blobs;
    use super::present::index::{self, Versions};
    let files = |repo: &gix::Repository, tree| index::entries_of_tree(repo, tree).unwrap();
    type Writer<'a> = &'a dyn Fn(&gix::Repository, gix::ObjectId, gix::ObjectId);
    let writers: [Writer<'_>; 3] = [
        &|repo, from, to| index::bring(repo, Some(from), to).unwrap(),
        &|repo, _, to| {
            index::reset_unmerged(
                repo,
                &index::Goal::of_tree(to),
                &Default::default(),
                &Default::default(),
            )
            .unwrap()
        },
        &|repo, _, to| {
            let to = files(repo, to);
            let all = to
                .iter()
                .map(|(path, e)| (path.clone(), Versions::Merged(*e)));
            index::put_versions(repo, &all.collect::<Vec<_>>()).unwrap();
        },
    ];
    for write in writers {
        let f = Fixture::new();
        for path in ["a", "dir/b", "new/c"] {
            put(&f.dir, path, "next\n");
        }
        put(&f.dir, "z", "mine\n");
        put(&f.dir, "mine", "odd\n");
        let repo = gix_at(&f.dir).unwrap();
        let of = |id| blobs::tree_of(&repo, id).unwrap();
        write(&repo, of(&f.old), of(&f.next));
        let index = std::fs::File::options().write(true).open(repo.index_path());
        let later = std::time::SystemTime::now() + Duration::from_secs(3);
        index.unwrap().set_modified(later).unwrap();
        assert_eq!(git(&f.dir, &["diff", "--name-only"]), "mine\nz");
    }
}

fn ignoring(f: &Fixture, rules: &str) {
    std::fs::write(f.dir.join(".git/info/exclude"), rules).unwrap();
}

fn read(f: &Fixture, path: &str) -> String {
    std::fs::read_to_string(f.dir.join(path)).unwrap()
}

#[test]
fn an_ignored_file_where_the_write_puts_one_refuses_says_so_and_changes_nothing() {
    let cases: [(&str, &[(&str, &str)]); 3] = [
        ("new/c\n", &[("new/c", "ignored\n")]),
        (
            "new/c\n",
            &[("new/c/x", "ignored\n"), ("new/c/y/z", "ignored\n")],
        ),
        ("new\n", &[("new", "ignored\n")]),
    ];
    for (n, (rules, files)) in cases.into_iter().enumerate() {
        let f = Fixture::new();
        ignoring(&f, rules);
        for (path, text) in files {
            put(&f.dir, path, text);
        }
        let before = f.stands();
        let refs = git(&f.dir, &["for-each-ref", "refs/heads"]);
        let e = f.advance().unwrap_err();
        let paths = e.in_the_way().unwrap_or_else(|| panic!("case {n}: {e:#}"));
        assert!(
            paths.iter().all(|p| p.contains("ignored")),
            "case {n}: {paths:?}"
        );
        assert!(
            format!("{e:#}").contains("new/c") || n == 2,
            "case {n}: {e:#}"
        );
        assert_eq!(f.stands(), before, "case {n}");
        assert_eq!(
            git(&f.dir, &["for-each-ref", "refs/heads"]),
            refs,
            "case {n}"
        );
        assert_eq!(id(&f.dir, "HEAD"), f.old, "case {n}");
        for (path, text) in files {
            assert_eq!(read(&f, path), *text, "case {n}");
        }
    }
}

#[test]
fn an_untracked_file_an_ignore_rule_does_not_hide_refuses_without_saying_ignored() {
    type Case<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a [&'a str]);
    let cases: [Case<'_>; 2] = [
        ("", &[("new/c", "mine\n")], &["new/c"]),
        (
            "x\n",
            &[("new/c/x", "ignored\n"), ("new/c/y", "mine\n")],
            &["new/c/x (ignored)", "new/c/y"],
        ),
    ];
    for (n, (rules, files, named)) in cases.into_iter().enumerate() {
        let f = Fixture::new();
        ignoring(&f, rules);
        for (path, text) in files {
            put(&f.dir, path, text);
        }
        let before = f.stands();
        let e = f.advance().unwrap_err();
        let paths = e.in_the_way().unwrap_or_else(|| panic!("case {n}: {e:#}"));
        assert_eq!(paths, named, "case {n}");
        assert_eq!(f.stands(), before, "case {n}");
        assert_eq!(id(&f.dir, "HEAD"), f.old, "case {n}");
        for (path, text) in files {
            assert_eq!(read(&f, path), *text, "case {n}");
        }
    }
}

#[test]
fn a_tracked_file_an_ignore_rule_also_matches_is_tracked_and_its_edits_refuse() {
    let f = Fixture::new();
    ignoring(&f, "a\n");
    put(&f.dir, "a", "edited\n");
    let before = f.stands();
    assert!(f.advance().is_err());
    assert_eq!(f.stands(), before);
    assert_eq!(read(&f, "a"), "edited\n");
    assert_eq!(id(&f.dir, "HEAD"), f.old);
}

#[test]
fn the_json_form_of_an_ignored_collision_has_exactly_the_path() {
    let f = Fixture::new();
    ignoring(&f, "new/c\n");
    put(&f.dir, "new/c", "ignored\n");
    let e = f.advance().unwrap_err();
    assert_eq!(e.in_the_way(), Some(vec!["new/c (ignored)".to_owned()]));
    let wire = serde_json::to_value(crate::vcs::VcsErrorOutput::from(&e)).unwrap();
    assert_eq!(wire["kind"], "untracked-collision");
    assert_eq!(wire["paths"], serde_json::json!(["new/c"]));
}

#[cfg(unix)]
#[test]
fn ignore_rules_that_cannot_be_read_change_the_wording_and_nothing_else() {
    use std::os::unix::fs::PermissionsExt as _;
    for broken in ["directory", "unreadable"] {
        let at = crate::tempdir().unwrap();
        let rules = at.path().join("rules");
        match broken {
            "directory" => std::fs::create_dir(&rules).unwrap(),
            _ => {
                std::fs::write(&rules, "new/c\n").unwrap();
                std::fs::set_permissions(&rules, std::fs::Permissions::from_mode(0o000)).unwrap();
            }
        }
        let configured = |f: &Fixture| {
            git(
                &f.dir,
                &["config", "core.excludesFile", rules.to_str().unwrap()],
            );
        };
        let f = Fixture::new();
        configured(&f);
        f.advance().unwrap_or_else(|e| panic!("{broken}: {e:#}"));
        assert_eq!(id(&f.dir, "HEAD"), f.next, "{broken}");

        let f = Fixture::new();
        configured(&f);
        put(&f.dir, "new/c", "mine\n");
        let e = f.advance().unwrap_err();
        assert_eq!(e.in_the_way(), Some(vec!["new/c".to_owned()]), "{broken}");
        assert_eq!(read(&f, "new/c"), "mine\n", "{broken}");
        assert_eq!(id(&f.dir, "HEAD"), f.old, "{broken}");
    }
}

/// What stands at `new/c`, where the move adds a file, in each way something
/// untracked can.
#[derive(Clone, Copy, Debug)]
enum Standing {
    File,
    Ignored,
    Directory,
    #[cfg(unix)]
    Link,
}

#[cfg(unix)]
const STANDING: [Standing; 4] = [
    Standing::File,
    Standing::Ignored,
    Standing::Directory,
    Standing::Link,
];
#[cfg(not(unix))]
const STANDING: [Standing; 3] = [Standing::File, Standing::Ignored, Standing::Directory];

fn stand(dir: &Path, what: Standing) {
    match what {
        Standing::File => put(dir, "new/c", "mine\n"),
        Standing::Ignored => {
            std::fs::write(dir.join(".git/info/exclude"), "new/c\n").unwrap();
            put(dir, "new/c", "mine\n");
        }
        Standing::Directory => put(dir, "new/c/x", "mine\n"),
        #[cfg(unix)]
        Standing::Link => {
            std::fs::create_dir_all(dir.join("new")).unwrap();
            let to = Path::new("elsewhere");
            let kind = crate::symlink::LinkTarget::on_disk(to);
            crate::symlink::create(to, &dir.join("new/c"), kind).unwrap();
        }
    }
}

fn what_stands_in_the_way(f: &Fixture, what: Standing) -> (String, bool) {
    let at = f.dir.join("new/c");
    match what {
        Standing::Directory => (read(f, "new/c/x"), at.is_dir()),
        #[cfg(unix)]
        Standing::Link => (
            std::fs::read_link(&at).unwrap().display().to_string(),
            at.symlink_metadata().unwrap().is_symlink(),
        ),
        _ => (read(f, "new/c"), at.is_file()),
    }
}

fn refused_where_it_stands(f: &Fixture, e: &VcsError, what: Standing, case: &str) {
    let named = match what {
        Standing::Ignored => "new/c (ignored)",
        Standing::Directory => "new/c/x",
        _ => "new/c",
    };
    let paths = e.in_the_way();
    assert_eq!(paths, Some(vec![named.to_owned()]), "{case}: {e:#}");
    assert!(
        format!("{e:#}").contains("new/c"),
        "{case}: the path is in the message: {e:#}"
    );
    assert_eq!(id(&f.dir, "HEAD"), f.old, "{case}");
    assert_eq!(id(&f.dir, "main"), f.old, "{case}");
}

#[test]
fn what_stands_in_the_way_of_a_file_is_named_by_the_files_that_could_not_be_written() {
    for what in STANDING {
        let f = Fixture::new();
        let session = Session::open(&f.dir).unwrap();
        let to = session.repo.store().get_commit(&jj_id(&f.next)).unwrap();
        let (to, moved) = (to.tree(), ["new/c".to_owned()]);
        let said = || named_in_the_way(&session.git, &to, &moved).unwrap();
        assert!(!said().contains("new/c"), "{what:?}: {}", said());
        stand(&f.dir, what);
        assert_eq!(said(), "new/c in the way", "{what:?}");
    }
}

#[test]
fn a_move_that_drops_edits_refuses_where_something_stands_in_the_way_of_a_file() {
    for edits in [Edits::Dropped, Edits::Carried] {
        for what in STANDING {
            let case = format!("{edits:?} {what:?}");
            let f = Fixture::new();
            stand(&f.dir, what);
            let before = f.stands();
            let held = what_stands_in_the_way(&f, what);
            let e = f.advance_with(edits).unwrap_err();
            refused_where_it_stands(&f, &e, what, &case);
            assert_eq!(f.stands(), before, "{case}");
            assert_eq!(what_stands_in_the_way(&f, what), held, "{case}");
            assert!(!f.dir.join(".git/rwv-store-writing").exists(), "{case}");
        }
    }
}
