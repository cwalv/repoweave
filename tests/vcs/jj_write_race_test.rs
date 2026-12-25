//! What else goes on in the checkout a landing writes, and what is left of
//! both: git's own commits, an editor's saves, `jj` commands, a write that
//! fails, and a kill at each step.

use crate::common;
use crate::common::jj_command::{self, jj, jj_workspace};
use crate::common::pause::Paused;
use jj_lib::object_id::ObjectId as _;
use jj_lib::repo::{MutableRepo, Repo as _};
use pollster::FutureExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;

pub(super) const APP: &str = "github/acme/app";
const LANDED: [&str; 3] = ["a.txt", "dir/b.txt", "z.txt"];

/// The steps of a write once it holds its locks and before its last one.
const STEPS: [&str; 8] = [
    "store-checked",
    "store-noted",
    "store-files",
    "store-index",
    "store-marked",
    "store-refs",
    "store-head",
    "store-published",
];

/// A member on `main` in the primary, and a seat with a commit to land there
/// that changes three of its files and adds one.
pub(super) struct Landing {
    pub(super) w: common::PushWorkspace,
    pub(super) app: PathBuf,
    pub(super) seat: PathBuf,
    base: String,
}

pub(super) fn git(dir: &Path, args: &[&str]) -> String {
    common::git_in(dir, args).trim().to_owned()
}

pub(super) fn write(dir: &Path, path: &str, text: &str) {
    let at = dir.join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, text).unwrap();
}

fn read(dir: &Path, path: &str) -> String {
    std::fs::read_to_string(dir.join(path)).unwrap()
}

pub(super) fn ok(out: &Output) {
    assert!(out.status.success(), "{}", common::cli::describe(out));
}

pub(super) fn seat_of(w: &common::PushWorkspace, name: &str) -> PathBuf {
    let out = common::rwv()
        .args(["workweave", "create", "--project", "proj", name])
        .current_dir(&w.workspace)
        .output()
        .unwrap();
    ok(&out);
    let seats = w.workspace.parent().unwrap().join(".workweaves");
    seats.join(format!("proj--{name}"))
}

impl Landing {
    pub(super) fn new() -> Self {
        let w = common::build_verbatim_workspace("proj", &[(APP, "owned")], Some("linear"));
        let app = w.workspace.join(APP);
        for path in LANDED.into_iter().chain(["mine.txt"]) {
            write(&app, path, "old\n");
        }
        git(&app, &["add", "."]);
        git(&app, &["commit", "-qm", "files"]);
        let out = common::rwv()
            .args(["lock", "--commit"])
            .current_dir(&w.workspace)
            .output()
            .unwrap();
        ok(&out);
        let base = git(&app, &["rev-parse", "HEAD"]);
        let seat = seat_of(&w, "seat");
        let theirs = seat.join(APP);
        for path in LANDED.into_iter().chain(["new.txt"]) {
            write(&theirs, path, "landed\n");
        }
        git(&theirs, &["add", "."]);
        git(&theirs, &["commit", "-qm", "the landing"]);
        Self { w, app, seat, base }
    }

    pub(super) fn rwv(&self, args: &[&str]) -> Command {
        let mut cmd = common::rwv_std();
        cmd.args(args)
            .current_dir(&self.seat)
            .env("RWV_TEST_PAUSE_IN", &self.app);
        cmd
    }

    /// The landing, held at `step` of its write to the primary's checkout.
    pub(super) fn held_at(&self, step: &str) -> Paused {
        let dir = self
            .w
            .workspace
            .parent()
            .unwrap()
            .join(format!("hold-{step}"));
        Paused::spawn(self.rwv(&["land"]), step, &dir).unwrap_or_else(|e| panic!("{e}"))
    }

    /// End the landing as its refusal says to: go on with it, or where the
    /// branch it lands on moved, take it back and land again.
    fn go_on(&self) {
        let out = self.rwv(&["land", "--continue"]).output().unwrap();
        if !out.status.success() {
            ok(&self.rwv(&["abort"]).output().unwrap());
            self.land_on_what_is_new();
        }
    }

    /// Land once the primary's own new commit is in its lock.
    fn land_on_what_is_new(&self) {
        let mut lock = self.rwv(&["lock", "--commit"]);
        ok(&lock.current_dir(&self.w.workspace).output().unwrap());
        ok(&self.rwv(&["land"]).output().unwrap());
    }

    fn end(&self, held: Paused) {
        let out = held.release();
        if !out.status.success() {
            self.go_on();
        }
    }

    fn at_tip(&self, path: &str) -> String {
        git(&self.app, &["show", &format!("main:{path}")])
    }

    fn assert_landed(&self, during: &str) {
        for path in LANDED.into_iter().chain(["new.txt"]) {
            assert_eq!(self.at_tip(path), "landed", "{path}, {during}");
            assert_eq!(read(&self.app, path), "landed\n", "{path}, {during}");
        }
    }

    fn status(&self) -> String {
        // An index newer than every file has its stat data trusted, as a
        // user's later command finds it.
        git(&self.app, &["status", "--porcelain"])
    }

    /// HEAD, the refs, the index and the files as git reads them.
    fn stands(&self) -> Vec<String> {
        let mut all = vec![
            git(&self.app, &["symbolic-ref", "HEAD"]),
            git(&self.app, &["for-each-ref", "refs/heads/main"]),
            git(&self.app, &["ls-files", "--stage"]),
            self.status(),
        ];
        all.extend(LANDED.map(|path| read(&self.app, path)));
        all.push(self.app.join("new.txt").exists().to_string());
        all
    }
}

fn try_git(dir: &Path, args: &[&str]) -> Output {
    let mut cmd = common::git();
    cmd.args(args).current_dir(dir).output().unwrap()
}

/// Before a write is under way, before its files, after them, and after its refs.
const AROUND: [&str; 4] = [
    "store-planned",
    "store-checked",
    "store-index",
    "store-refs",
];

const AMEND: [&str; 5] = ["commit", "-qa", "--amend", "-m", "amended"];

/// Edit a file and commit it with each of `commands` in the primary's checkout
/// while the landing is held at each step, and again after it where git would
/// not.
fn beside(commands: &[&[&str]], steps: &[&str]) {
    for step in steps {
        let l = Landing::new();
        let held = l.held_at(step);
        write(&l.app, "mine.txt", "mine\n");
        let commit = || {
            let ran = commands.iter().map(|args| try_git(&l.app, args));
            ran.into_iter().find(|out| !out.status.success())
        };
        let first = commit();
        l.end(held);
        if let Some(first) = first {
            let said = String::from_utf8_lossy(&first.stderr);
            assert!(said.contains("index.lock"), "{step}: {said}");
            assert!(commit().is_none(), "{step}");
        }
        l.assert_landed(step);
        assert_eq!(l.at_tip("mine.txt"), "mine", "{step}");
        assert_eq!(l.status(), "", "{step}");
    }
}

#[test]
fn a_git_commit_made_while_a_landing_writes_leaves_both() {
    beside(&[&["add", "mine.txt"], &["commit", "-qm", "mine"]], &AROUND);
}

#[test]
fn a_git_commit_of_all_edits_made_while_a_landing_writes_leaves_both() {
    beside(&[&["commit", "-qam", "mine"]], &AROUND);
}

#[test]
fn a_git_amend_made_while_a_landing_writes_leaves_both() {
    beside(&[&AMEND], &AROUND[1..]);
}

#[test]
fn a_git_amend_made_before_a_landing_writes_stops_it_with_nothing_written() {
    let l = Landing::new();
    let held = l.held_at("store-planned");
    write(&l.app, "mine.txt", "mine\n");
    ok(&try_git(&l.app, &AMEND));
    let amended = l.stands();
    let out = held.release();
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(l.stands(), amended);
    assert_eq!(l.at_tip("mine.txt"), "mine");
    assert_eq!(git(&l.seat.join(APP), &["show", "HEAD:a.txt"]), "landed");
}

#[test]
fn an_edit_saved_while_a_landing_writes_stays_and_shows() {
    for step in ["store-index", "store-refs", "store-head"] {
        let l = Landing::new();
        let held = l.held_at(step);
        write(&l.app, "z.txt", "saved\n");
        write(&l.app, "mine.txt", "saved\n");
        ok(&held.release());
        assert_eq!(l.at_tip("z.txt"), "landed", "{step}");
        assert_eq!(read(&l.app, "z.txt"), "saved\n", "{step}");
        assert_eq!(l.status(), "M mine.txt\n M z.txt", "{step}");
    }
}

#[test]
fn an_edit_saved_where_a_landing_is_about_to_write_stops_it_with_nothing_written() {
    let l = Landing::new();
    let held = l.held_at("store-planned");
    write(&l.app, "z.txt", "saved\n");
    let out = held.release();
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(git(&l.app, &["rev-parse", "main"]), l.base);
    assert_eq!(l.status(), "M z.txt");
    assert_eq!(read(&l.app, "a.txt"), "old\n");
    git(&l.app, &["checkout", "-q", "z.txt"]);
    l.go_on();
    l.assert_landed("after the edit went");
}

/// Run `command` as a `jj` command in the primary's checkout while the landing
/// is held at each step: it waits, and then finds the landing done.
fn jj_beside(
    command: impl Fn(&mut MutableRepo) + Copy + Send + Sync,
    check: impl Fn(&Landing, &str),
) {
    for step in AROUND {
        let l = Landing::new();
        jj(&l.app, |_| {});
        git(&l.app, &["checkout", "-q", "main"]);
        let held = l.held_at(step);
        write(&l.app, "mine.txt", "mine\n");
        std::thread::scope(|scope| {
            let running = scope.spawn(|| jj_command::jj_with_edits(&l.app, command));
            std::thread::sleep(Duration::from_millis(300));
            assert!(!running.is_finished(), "jj did not wait at {step}");
            ok(&held.release());
            running.join().unwrap();
        });
        l.assert_landed(step);
        assert_eq!(read(&l.app, "mine.txt"), "mine\n", "{step}");
        check(&l, step);
    }
}

fn files_commit(repo: &MutableRepo) -> jj_lib::commit::Commit {
    let name = jj_lib::ref_name::WorkspaceName::DEFAULT;
    let id = repo.view().get_wc_commit_id(name).unwrap();
    repo.store().get_commit(id).unwrap()
}

#[test]
fn a_jj_describe_beside_a_landing_waits_and_leaves_both() {
    jj_beside(
        |repo| {
            let files = files_commit(repo);
            let made = repo
                .rewrite_commit(&files)
                .block_on()
                .set_description("mine\n");
            made.write().block_on().unwrap();
        },
        |l, step| {
            let ws = jj_workspace(&l.app);
            let repo = ws.load_at_head().block_on().unwrap();
            let id = repo.view().get_wc_commit_id(ws.workspace_name()).unwrap();
            let files = repo.store().get_commit(id).unwrap();
            assert_eq!(files.description(), "mine\n", "{step}");
            assert_eq!(
                files.parent_ids()[0].hex(),
                git(&l.app, &["rev-parse", "main"])
            );
            assert_eq!(l.status(), "M mine.txt", "{step}");
        },
    );
}

#[test]
fn a_jj_squash_beside_a_landing_waits_and_leaves_both() {
    jj_beside(
        |repo| {
            let files = files_commit(repo);
            let parent = files.parents().block_on().unwrap().remove(0);
            let squashed = repo
                .rewrite_commit(&parent)
                .block_on()
                .set_tree(files.tree());
            let squashed = squashed.write().block_on().unwrap();
            repo.record_abandoned_commit(&files);
            let name = jj_lib::ref_name::WorkspaceName::DEFAULT.to_owned();
            repo.check_out(name, &squashed).block_on().unwrap();
        },
        |l, step| {
            assert_eq!(l.at_tip("mine.txt"), "mine", "{step}");
            assert_eq!(l.status(), "", "{step}");
        },
    );
}

#[test]
fn a_jj_commit_beside_a_landing_waits_and_leaves_both() {
    jj_beside(
        |repo| {
            let files = files_commit(repo);
            let made = repo
                .rewrite_commit(&files)
                .block_on()
                .set_description("mine\n");
            let made = made.write().block_on().unwrap();
            let name = jj_lib::ref_name::WorkspaceName::DEFAULT.to_owned();
            repo.check_out(name, &made).block_on().unwrap();
        },
        |l, step| {
            assert_eq!(git(&l.app, &["show", "HEAD:mine.txt"]), "mine", "{step}");
            assert_eq!(
                git(&l.app, &["rev-parse", "HEAD~1"]),
                git(&l.app, &["rev-parse", "main"])
            );
            assert_eq!(l.status(), "", "{step}");
        },
    );
}

#[test]
fn a_landing_killed_at_any_step_then_looked_at_with_jj_goes_on_whole() {
    for step in STEPS {
        let l = Landing::new();
        l.held_at(step).kill();
        // As a user does where git says so.
        let _ = std::fs::remove_file(l.app.join(".git/index.lock"));
        jj_command::jj_with_edits(&l.app, |_| {});
        l.go_on();
        l.assert_landed(step);
        assert_eq!(l.status(), "", "{step}");
        write(&l.app, "mine.txt", "mine\n");
        git(&l.app, &["commit", "-qam", "mine"]);
        l.assert_landed(step);
        assert_eq!(l.at_tip("mine.txt"), "mine", "{step}");
    }
}

#[test]
fn a_landing_killed_at_any_step_and_aborted_leaves_the_parent_as_it_was() {
    for step in STEPS {
        let l = Landing::new();
        let before = l.stands();
        l.held_at(step).kill();
        ok(&l.rwv(&["abort"]).output().unwrap());
        assert_eq!(l.stands(), before, "{step}");
        assert!(!l.app.join(".git/index.lock").exists(), "{step}");
    }
}

#[cfg(unix)]
pub(super) fn set_mode(at: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(at, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// After a landing that could not write one of its files: nothing of it is in
/// the primary, the user's next commit takes none of it out, and it goes on.
#[cfg(unix)]
fn assert_failed_whole(l: &Landing, out: &Output, before: &[String]) {
    let said = common::cli::describe(out);
    set_mode(&l.app.join("dir"), 0o755);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("dir"), "{said}");
    assert_eq!(l.stands(), before, "{said}");
    assert!(!l.app.join(".git/rwv-store-writing").exists());
    write(&l.app, "mine.txt", "mine\n");
    git(&l.app, &["commit", "-qam", "mine"]);
    l.go_on();
    l.assert_landed("after the write that failed");
    assert_eq!(l.at_tip("mine.txt"), "mine");
    assert_eq!(l.status(), "");
}

#[cfg(unix)]
#[test]
fn a_landing_over_a_read_only_directory_leaves_the_parent_as_it_was() {
    let l = Landing::new();
    let before = l.stands();
    set_mode(&l.app.join("dir"), 0o555);
    let out = l.rwv(&["land"]).output().unwrap();
    assert_failed_whole(&l, &out, &before);
}

#[cfg(unix)]
#[test]
fn a_landing_that_fails_on_its_second_file_puts_the_first_back() {
    let l = Landing::new();
    let before = l.stands();
    let held = l.held_at("store-noted");
    set_mode(&l.app.join("dir"), 0o555);
    let out = held.release();
    assert_failed_whole(&l, &out, &before);
}

#[cfg(unix)]
#[test]
fn a_landing_beside_an_open_commit_editor_refuses_by_name_and_goes_on_after_it() {
    let l = Landing::new();
    jj(&l.app, |_| {});
    git(&l.app, &["checkout", "-q", "main"]);
    let scratch = l.w.workspace.parent().unwrap();
    let (opened, close) = (scratch.join("opened"), scratch.join("close"));
    let editor = scratch.join("editor");
    common::write_executable(
        &editor,
        format!(
            "#!/bin/sh\necho mine > \"$1\"\ntouch '{}'\nwhile [ ! -e '{}' ]; do sleep 0.05; done\n",
            opened.display(),
            close.display()
        ),
    );
    let mut commit = common::git()
        .args(["commit", "-qa", "--allow-empty"])
        .current_dir(&l.app)
        .env("GIT_EDITOR", &editor)
        .spawn()
        .unwrap();
    while !opened.exists() {
        assert!(commit.try_wait().unwrap().is_none(), "git opened no editor");
        std::thread::sleep(Duration::from_millis(10));
    }
    let lock = std::fs::read(l.app.join(".git/index.lock")).unwrap();
    let started = Instant::now();
    let out = l.rwv(&["land"]).output().unwrap();
    let took = started.elapsed();
    let said = common::cli::describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains(APP), "{said}");
    assert!(took < Duration::from_secs(20), "{took:?}");
    assert_eq!(git(&l.app, &["rev-parse", "main"]), l.base);
    assert_eq!(read(&l.app, "a.txt"), "old\n");
    assert_eq!(std::fs::read(l.app.join(".git/index.lock")).unwrap(), lock);
    let jj_lock =
        jj_lib::lock::FileLock::try_lock(l.app.join(".jj/repo").join("git_import_export.lock"));
    assert!(
        jj_lock.unwrap().is_some(),
        "nothing is held once it refused"
    );

    std::fs::write(&close, "").unwrap();
    assert!(commit.wait().unwrap().success());
    l.land_on_what_is_new();
    l.assert_landed("after the editor closed");
    let subjects = git(&l.app, &["log", "--format=%s", "main"]);
    assert!(subjects.lines().any(|s| s == "mine"), "{subjects}");
}

#[test]
fn a_second_rwv_on_the_store_waits_for_the_first_and_says_so() {
    let l = Landing::new();
    let other = seat_of(&l.w, "other");
    write(&other.join(APP), "other.txt", "other\n");
    git(&other.join(APP), &["add", "."]);
    git(&other.join(APP), &["commit", "-qm", "other"]);
    let held = l.held_at("store-files");
    let mut sync = common::rwv_std()
        .args(["land"])
        .current_dir(&other)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(3));
    assert!(sync.try_wait().unwrap().is_none(), "it did not wait");
    assert_eq!(git(&l.app, &["rev-parse", "main"]), l.base);
    ok(&held.release());
    let out = sync.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(said.contains("waiting"), "{said}");
    if !out.status.success() {
        let again = common::rwv_std()
            .args(["land", "--continue"])
            .current_dir(&other)
            .output()
            .unwrap();
        ok(&again);
    }
    l.assert_landed("beside another landing");
    assert_eq!(l.at_tip("other.txt"), "other");
    assert_eq!(l.status(), "");
}

#[test]
fn a_landing_moves_no_branch_and_no_checkout_it_does_not_name() {
    let l = Landing::new();
    let other = seat_of(&l.w, "other").join(APP);
    let branch = git(&other, &["symbolic-ref", "--short", "HEAD"]);
    jj(&l.app, |_| {});
    git(&l.app, &["checkout", "-q", "main"]);
    // jj's branch moves with git's left behind, as where jj could not write it.
    let ws = jj_workspace(&l.app);
    let mut tx = ws.load_at_head().block_on().unwrap().start_transaction();
    let main = common::jj_command::commit_at(tx.repo(), &l.base);
    let ahead = tx
        .repo_mut()
        .new_commit(vec![main.id().clone()], main.tree());
    let ahead = ahead
        .set_description("jj's own\n")
        .write()
        .block_on()
        .unwrap();
    let target = jj_lib::op_store::RefTarget::normal(ahead.id().clone());
    tx.repo_mut()
        .set_local_bookmark_target(branch.as_str().as_ref(), target);
    tx.commit("jj's own").block_on().unwrap();

    ok(&l.rwv(&["land"]).output().unwrap());

    l.assert_landed("beside a branch jj moved");
    assert_eq!(git(&other, &["rev-parse", &branch]), l.base);
    assert_eq!(git(&other, &["symbolic-ref", "--short", "HEAD"]), branch);
    assert_eq!(git(&other, &["status", "--porcelain"]), "");
}

#[test]
fn every_operation_a_landing_makes_names_its_checkout() {
    let l = Landing::new();
    ok(&l.rwv(&["land"]).output().unwrap());
    let ws = jj_workspace(&l.app);
    let repo = ws.load_at_head().block_on().unwrap();
    let mut left = vec![repo.operation().clone()];
    let mut landings = 0;
    while let Some(op) = left.pop() {
        let meta = op.metadata();
        if meta.username == "rwv" && meta.description.starts_with("rwv: ") {
            assert!(meta.workspace_name.is_some(), "{}", meta.description);
        }
        if meta.description == "rwv: advance" {
            let by = meta.workspace_name.as_ref().map(|name| name.as_str());
            landings += usize::from(by == Some("default"));
        }
        left.extend(op.parents().block_on().unwrap());
    }
    assert!(landings > 0);
}

/// Run `cmd`, and fail where it is not done in two minutes.
#[cfg(unix)]
fn in_time(mut cmd: Command) -> Output {
    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > Duration::from_secs(120) {
            child.kill().unwrap();
            panic!("still running after two minutes");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

/// `script`, run by whichever process comes to it first and by no other: the
/// rwv or git in it may run the very hook or filter it stands in.
#[cfg(unix)]
fn once(marker: &Path, script: &str) -> String {
    format!(
        "if mkdir '{}' 2>/dev/null; then {script}; fi",
        marker.display()
    )
}

/// An rwv that writes to the primary's stores, with what came of it in `said`.
#[cfg(unix)]
fn a_writing_rwv(l: &Landing, said: &Path) -> String {
    format!(
        "(unset GIT_DIR GIT_INDEX_FILE GIT_WORK_TREE; cd '{}' && '{}' lock --commit; echo ended) >'{}' 2>&1 </dev/null",
        l.w.workspace.display(),
        env!("CARGO_BIN_EXE_rwv"),
        said.display()
    )
}

#[cfg(unix)]
#[test]
fn a_hook_a_landing_runs_may_use_git_and_rwv() {
    let l = Landing::new();
    let beside = l.w.workspace.parent().unwrap();
    let said = beside.join("said");
    let does = format!(
        "git commit -q --allow-empty -m hook; {}",
        a_writing_rwv(&l, &said)
    );
    common::write_executable(
        &l.app.join(".git/hooks/post-merge"),
        format!("#!/bin/sh\n{}\n", once(&beside.join("ran"), &does)),
    );
    let out = in_time(l.rwv(&["land"]));
    let rwv = std::fs::read_to_string(&said).unwrap_or_default();
    let both = format!("{}\nthe hook's rwv: {rwv}", common::cli::describe(&out));
    assert!(rwv.ends_with("ended\n"), "the hook ran whole: {both}");
    assert!(!rwv.contains("started this rwv"), "{both}");
    let subjects = git(&l.app, &["log", "--format=%s", "main"]);
    assert!(subjects.lines().any(|s| s == "hook"), "{both}\n{subjects}");
    l.assert_landed("with a hook");
}

#[cfg(unix)]
#[test]
fn a_landing_whose_filter_starts_a_writing_rwv_ends() {
    let l = Landing::new();
    let beside = l.w.workspace.parent().unwrap();
    let said = beside.join("said");
    let info = l.app.join(".git/info");
    std::fs::create_dir_all(&info).unwrap();
    std::fs::write(info.join("attributes"), "a.txt filter=asks\n").unwrap();
    let asks = once(&beside.join("ran"), &a_writing_rwv(&l, &said));
    let asks = format!("{asks}; cat");
    git(&l.app, &["config", "filter.asks.clean", &asks]);
    git(&l.app, &["config", "filter.asks.smudge", &asks]);
    let out = in_time(l.rwv(&["land"]));
    let rwv = std::fs::read_to_string(&said).unwrap_or_default();
    assert!(rwv.ends_with("ended\n"), "{}", common::cli::describe(&out));
    if !out.status.success() {
        assert_eq!(git(&l.app, &["rev-parse", "main"]), l.base);
        std::fs::remove_file(info.join("attributes")).unwrap();
        l.go_on();
    }
    l.assert_landed("with a filter");
}

#[test]
#[cfg(unix)]
fn two_landings_that_both_change_the_lock_end() {
    let l = Landing::new();
    common::set_up_lock_driver_committed(l.w.workspace.join("projects/proj"));
    let other = seat_of(&l.w, "other");
    for (seat, name) in [(&l.seat, "one"), (&other, "two")] {
        write(&seat.join(APP), name, "x\n");
        git(&seat.join(APP), &["add", "."]);
        git(&seat.join(APP), &["commit", "-qm", name]);
        let mut lock = common::rwv_std();
        lock.args(["lock", "--commit"]).current_dir(seat);
        ok(&in_time(lock));
    }
    ok(&in_time(l.rwv(&["land"])));
    let mut land = common::rwv_std();
    land.args(["land"]).current_dir(&other);
    ok(&in_time(land));
    l.assert_landed("beside another lock");
    assert_eq!(l.at_tip("two"), "x");
    let tip = git(&l.app, &["rev-parse", "main"]);
    let lock = read(&l.w.workspace.join("projects/proj"), "rwv.lock");
    assert!(lock.contains(&tip), "{lock}");
}

/// What `rwv status` and `rwv doctor` come to in each of `workspaces`.
#[cfg(unix)]
fn readings(workspaces: &[&Path]) -> Vec<String> {
    let mut all = Vec::new();
    for at in workspaces {
        for verb in ["status", "doctor"] {
            let mut cmd = common::rwv_std();
            cmd.args([verb]).current_dir(at);
            all.push(common::cli::describe(&in_time(cmd)));
        }
    }
    all
}

/// A primary and a seat of it whose member has no `.jj` in either.
#[cfg(unix)]
fn not_jjs_yet() -> (common::PushWorkspace, PathBuf) {
    let w = common::build_verbatim_workspace("proj", &[(APP, "owned")], Some("linear"));
    let seat = seat_of(&w, "zero");
    for member in [w.workspace.join(APP), seat.join(APP)] {
        std::fs::remove_dir_all(member.join(".jj")).unwrap();
    }
    (w, seat)
}

/// A seat whose making is held as it makes jj's store: the making of another
/// waits and succeeds too, and a verb that only reads neither waits nor fails,
/// in the store's own checkout and in another.
#[cfg(unix)]
#[test]
fn two_seats_made_at_once_are_both_made_and_a_reader_waits_for_neither() {
    let (w, seat) = not_jjs_yet();
    let app = w.workspace.join(APP);
    let make = |name: &str| {
        let mut cmd = common::rwv_std();
        cmd.args(["workweave", "create", "--project", "proj", name])
            .current_dir(&w.workspace)
            .env("RWV_TEST_PAUSE_IN", app.join(".git"));
        cmd
    };
    let hold = w.workspace.parent().unwrap().join("hold");
    let first = Paused::spawn(make("one"), "store-making", &hold);
    let first = first.unwrap_or_else(|e| panic!("{e}"));
    std::thread::scope(|scope| {
        let second = scope.spawn(|| make("two").output().unwrap());
        for said in readings(&[&w.workspace, &seat]) {
            assert!(!said.contains("only reads"), "{said}");
            assert!(!said.contains("jj's"), "{said}");
        }
        for at in [&w.workspace, &seat] {
            let mut status = common::rwv_std();
            status.args(["status"]).current_dir(at);
            ok(&in_time(status));
        }
        assert!(!second.is_finished(), "the second did not wait");
        ok(&first.release());
        ok(&second.join().unwrap());
    });
    let list = common::rwv_std()
        .args(["workweave", "list"])
        .current_dir(&w.workspace)
        .output()
        .unwrap();
    let said = common::cli::describe(&list);
    for name in ["one", "two"] {
        assert!(said.contains(name), "{said}");
        let seat = w.workspace.parent().unwrap().join(".workweaves");
        let member = seat.join(format!("proj--{name}")).join(APP);
        assert_eq!(git(&member, &["status", "--porcelain"]), "", "{name}");
    }
}

/// jj-lib makes `.jj` file by file. However far it came, a verb that only reads
/// says what it says where there is none.
#[cfg(unix)]
#[test]
fn a_store_part_made_reads_as_one_jj_does_not_know_yet() {
    let (w, seat) = not_jjs_yet();
    let app = w.workspace.join(APP);
    git(&app, &["checkout", "-q", "--detach"]);
    let workspaces = [w.workspace.as_path(), seat.as_path()];
    let before = readings(&workspaces);
    let dot = app.join(".jj");
    for lacks in [
        "repo/op_heads/heads",
        "repo/op_store",
        "repo/index",
        "repo/store/type",
    ] {
        jj_command::colocate(&app);
        std::fs::write(app.join(".git/rwv-jj-making"), "").unwrap();
        let gone = dot.join(lacks);
        match gone.is_dir() {
            true => std::fs::remove_dir_all(gone).unwrap(),
            false => std::fs::remove_file(gone).unwrap(),
        }
        assert_eq!(readings(&workspaces), before, "without {lacks}");
        std::fs::remove_dir_all(&dot).unwrap();
    }
}

#[test]
fn a_sync_that_rebases_refuses_over_an_ignored_file_and_leaves_it() {
    let l = Landing::new();
    let info = l.app.join(".git/info");
    std::fs::create_dir_all(&info).unwrap();
    std::fs::write(info.join("exclude"), "gen.lock\n").unwrap();
    write(&l.app, "gen.lock", "tracked now\n");
    git(&l.app, &["add", "-f", "gen.lock"]);
    git(&l.app, &["commit", "-qm", "track it"]);
    let mut lock = l.rwv(&["lock", "--commit"]);
    ok(&lock.current_dir(&l.w.workspace).output().unwrap());
    let member = l.seat.join(APP);
    write(&member, "gen.lock", "mine\n");
    let tip = git(&member, &["rev-parse", "HEAD"]);

    let out = l.rwv(&["sync"]).output().unwrap();

    let said = common::cli::describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("gen.lock"), "{said}");
    assert!(said.contains("ignored"), "{said}");
    assert_eq!(read(&member, "gen.lock"), "mine\n", "{said}");
    assert_eq!(git(&member, &["rev-parse", "HEAD"]), tip, "{said}");
}

fn subjects(checkout: &Path) -> Vec<String> {
    let log = git(checkout, &["log", "--format=%s"]);
    log.lines().map(str::to_owned).collect()
}

#[track_caller]
fn assert_holds_once(checkout: &Path, subject: &str, during: &str) {
    let all = subjects(checkout);
    let times = all.iter().filter(|s| *s == subject).count();
    assert_eq!(times, 1, "{subject}, {during}: {all:?}");
}

/// A commit on the primary's `main`, in its lock, for a seat to take in.
fn move_main(l: &Landing) {
    write(&l.app, "main.txt", "main\n");
    git(&l.app, &["add", "main.txt"]);
    git(&l.app, &["commit", "-qm", "main moved"]);
    let mut lock = l.rwv(&["lock", "--commit"]);
    ok(&lock.current_dir(&l.w.workspace).output().unwrap());
}

#[test]
fn a_git_commit_made_in_a_seat_while_its_sync_writes_leaves_both() {
    for step in AROUND {
        let l = Landing::new();
        move_main(&l);
        let member = l.seat.join(APP);
        let mut sync = l.rwv(&["sync"]);
        sync.env("RWV_TEST_PAUSE_IN", &member);
        let hold = l.w.workspace.parent().unwrap().join("hold");
        let held = Paused::spawn(sync, step, &hold).unwrap_or_else(|e| panic!("{e}"));
        write(&member, "mine.txt", "mine\n");
        let commit = || try_git(&member, &["commit", "-qam", "mine"]);
        let first = commit();

        let out = held.release();

        if !first.status.success() {
            let said = String::from_utf8_lossy(&first.stderr);
            assert!(said.contains("index.lock"), "{step}: {said}");
            ok(&commit());
        }
        if !out.status.success() {
            let on = l.rwv(&["sync", "--continue"]).output().unwrap();
            if !on.status.success() {
                ok(&l.rwv(&["abort"]).output().unwrap());
                ok(&l.rwv(&["sync"]).output().unwrap());
            }
        }
        for subject in ["the landing", "mine", "main moved"] {
            assert_holds_once(&member, subject, step);
        }
        assert_eq!(read(&member, "mine.txt"), "mine\n", "{step}");
        assert_eq!(read(&member, "main.txt"), "main\n", "{step}");
        assert_eq!(git(&member, &["status", "--porcelain"]), "", "{step}");
    }
}

#[test]
fn a_sync_of_another_seat_waits_for_a_landing_that_writes_and_both_end() {
    let l = Landing::new();
    let other = seat_of(&l.w, "other");
    let member = other.join(APP);
    write(&member, "other.txt", "other\n");
    git(&member, &["add", "other.txt"]);
    git(&member, &["commit", "-qm", "the other seat"]);
    move_main(&l);
    let landing = l.held_at("store-files");
    let sync = || {
        let mut sync = common::rwv_std();
        sync.args(["sync"]).current_dir(&other);
        sync
    };
    let hold = l.w.workspace.parent().unwrap().join("hold-sync");
    let waiting = Paused::spawn(sync(), "store-waited-for", &hold);
    let waiting = waiting.unwrap_or_else(|e| panic!("{e}"));

    ok(&landing.release());
    ok(&waiting.release());
    ok(&sync().output().unwrap());

    l.assert_landed("beside a sync");
    for subject in ["the landing", "the other seat", "main moved"] {
        assert_holds_once(&member, subject, "beside a landing");
    }
    assert_eq!(git(&member, &["status", "--porcelain"]), "");
}

/// Git's library makes a ref's lock file; a kill inside the move leaves it, as
/// a killed git does.
#[test]
fn a_ref_lock_a_kill_left_is_named_and_once_it_is_gone_the_landing_ends_either_way() {
    for end in [&["land", "--continue"][..], &["abort"]] {
        let l = Landing::new();
        let before = l.stands();
        l.held_at("store-marked").kill();
        let lock = l.app.join(".git/refs/heads/main.lock");
        std::fs::write(&lock, "").unwrap();

        let refused = l.rwv(end).output().unwrap();
        let said = common::cli::describe(&refused);
        assert!(!refused.status.success(), "{said}");
        assert!(said.contains("main.lock"), "{said}");
        std::fs::remove_file(&lock).unwrap();
        ok(&l.rwv(end).output().unwrap());

        match end {
            ["abort"] => assert_eq!(l.stands(), before),
            _ => l.assert_landed("once the lock file is gone"),
        }
        assert_eq!(l.status(), "", "{end:?}");
    }
}

#[test]
fn a_cherry_pick_killed_after_any_repo_moved_is_put_back_by_abort() {
    for point in ["cherry-pick-member-copied", "cherry-pick-project-committed"] {
        let l = Landing::new();
        ok(&l.rwv(&["lock", "--commit"]).output().unwrap());
        let other = seat_of(&l.w, "other");
        let stands = || {
            [APP, "projects/proj"].map(|repo| {
                let at = other.join(repo);
                let head = git(&at, &["rev-parse", "HEAD"]);
                let branch = git(&at, &["symbolic-ref", "HEAD"]);
                (head, branch, git(&at, &["status", "--porcelain"]))
            })
        };
        let before = stands();
        let pick = || {
            let mut pick = common::rwv_std();
            pick.args(["cherry-pick", "proj--seat"]).current_dir(&other);
            pick
        };
        let hold = l.w.workspace.parent().unwrap().join("hold");
        let held = Paused::spawn(pick(), point, &hold);
        held.unwrap_or_else(|e| panic!("{e}")).kill();
        assert_ne!(stands(), before, "{point}: nothing had moved");

        let mut abort = common::rwv_std();
        ok(&abort.args(["abort"]).current_dir(&other).output().unwrap());

        assert_eq!(stands(), before, "{point}");
        ok(&pick().output().unwrap());
        assert_holds_once(&other.join(APP), "the landing", point);
    }
}
