//! A checkout another process writes, or an rwv write was cut short in, as
//! `rwv status` and `rwv doctor` read it from a second process: busy while
//! the writer or the VCS process it leads runs, interrupted once both have
//! ended, each naming what ends it; and a keyless write no verb can finish
//! ended by `rwv doctor --fix --abandon-interrupted`.

use std::path::{Path, PathBuf};
use std::process::Output;
#[cfg(unix)]
use std::time::{Duration, Instant};

use crate::common;
#[cfg(unix)]
use common::keyless::commit_begun_by_an_earlier_release;
use common::keyless::commit_left_by_an_earlier_release;

const PROJECT: &str = "app";
const LIB: &str = "local/owner/lib";

struct Weave {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    #[cfg(unix)]
    hooks: PathBuf,
    scratch: PathBuf,
}

impl Weave {
    fn project(&self) -> PathBuf {
        self.root.join("projects").join(PROJECT)
    }

    fn lib(&self) -> PathBuf {
        common::under(&self.root, LIB)
    }

    fn run(&self, args: &[&str]) -> Output {
        common::rwv()
            .args(args)
            .current_dir(&self.root)
            .output()
            .unwrap()
    }

    /// The lock moved past: the member holds a commit the lock does not pin.
    fn member_moves(&self) {
        let lib = self.lib();
        let more = lib.join("more.txt");
        let had = std::fs::read_to_string(&more).unwrap_or_default();
        std::fs::write(&more, format!("{had}more\n")).unwrap();
        common::git_in(&lib, &["add", "more.txt"]);
        common::git_in(&lib, &["commit", "-q", "-m", "more"]);
    }

    fn edits_the_manifest(&self) {
        let manifest = self.project().join("rwv.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        std::fs::write(&manifest, text + "# set\n").unwrap();
    }

    /// A commit of `rwv.toml` that an earlier release was killed in, once marked.
    fn left_killed(&self) {
        self.edits_the_manifest();
        commit_left_by_an_earlier_release(&self.project(), "commit-marked");
    }

    /// `rwv doctor --fix`, which declares the lock's merge driver in a commit.
    fn declares_the_driver(&self) -> std::process::Command {
        common::take_out_lock_driver(self.project());
        let mut rwv = common::rwv_std();
        rwv.args(["doctor", "--fix"]).current_dir(&self.root);
        rwv
    }

    /// That commit, held once its marker is written.
    fn held_commit(&self) -> common::pause::Paused {
        self.held_as_it_commits(self.declares_the_driver())
    }

    fn held_as_it_commits(&self, rwv: std::process::Command) -> common::pause::Paused {
        common::pause::Paused::spawn(rwv, "commit-marked", &self.scratch.join("pause"))
            .unwrap_or_else(|e| panic!("the commit of the driver reaches its marker: {e}"))
    }
}

/// Kill `held` and return once its process reads gone to the next verb.
fn killed(held: common::pause::Paused) {
    let pid = held.pid();
    held.kill();
    common::wait_until_gone(pid);
}

fn said(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn weave() -> Weave {
    let tmp = common::tempdir().unwrap();
    let root = tmp.path().join("ws");
    std::fs::create_dir_all(root.join("projects")).unwrap();
    let upstream = tmp.path().join("upstream").join("lib");
    std::fs::create_dir_all(&upstream).unwrap();
    common::git_in(&upstream, &["init", "-b", "main"]);
    std::fs::write(upstream.join("README.md"), "init\n").unwrap();
    common::git_in(&upstream, &["add", "."]);
    common::git_in(&upstream, &["commit", "-m", "initial"]);
    common::git_in(
        tmp.path(),
        &[
            "clone",
            &common::file_url(&upstream),
            &common::under(&root, LIB).to_string_lossy(),
        ],
    );
    let project = root.join("projects").join(PROJECT);
    std::fs::create_dir_all(&project).unwrap();
    common::git_in(&project, &["init", "-b", "main"]);
    common::set_up_lock_driver(&project);
    std::fs::write(project.join(".gitignore"), "*.code-workspace\n").unwrap();
    std::fs::write(
        project.join("rwv.toml"),
        format!(
            "[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \"{}\"\nbranch = \"main\"\nrole = \"owned\"\n",
            common::file_url(&upstream)
        ),
    )
    .unwrap();
    std::fs::write(root.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    common::record_trunk(&project);
    common::pin_every_member(&root);
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["commit", "-m", "initial"]);
    let hooks = tmp.path().join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    common::git_in(
        &project,
        &["config", "core.hooksPath", &hooks.to_string_lossy()],
    );
    let scratch = tmp.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    let weave = Weave {
        _tmp: tmp,
        root,
        #[cfg(unix)]
        hooks,
        scratch,
    };
    let out = weave.run(&["doctor"]);
    assert!(
        !said(&out).contains("checkout-"),
        "a fresh weave reads neither busy nor interrupted: {}",
        said(&out)
    );
    weave
}

/// A writer holding the project checkout: status and doctor read it busy,
/// naming the write and the process; nothing reads interrupted; `doctor
/// --fix` writes nothing there; and the writer then finishes.
#[test]
fn a_checkout_a_live_rwv_writes_reads_busy_and_is_left_to_it() {
    let w = weave();
    let held = w.held_commit();
    let head = common::git_in(w.project(), &["rev-parse", "HEAD"]);
    let pid = held.pid().to_string();

    let doctor = said(&w.run(&["doctor"]));
    let status = said(&w.run(&["status"]));
    let fixed = said(&w.run(&["doctor", "--fix"]));

    for (verb, text) in [("doctor", &doctor), ("status", &status)] {
        assert!(text.contains("busy"), "{verb}: {text}");
        assert!(text.contains("commit"), "{verb}: {text}");
        assert!(text.contains(&format!("process {pid}")), "{verb}: {text}");
        assert!(!text.contains("interrupted"), "{verb}: {text}");
    }
    assert!(doctor.contains("checkout-busy rwv"), "{doctor}");
    assert!(
        doctor.contains(&format!(
            "{}{}; run this again",
            std::path::MAIN_SEPARATOR,
            Path::new("projects").join(PROJECT).display()
        )),
        "the busy checkout is named in the host's spelling: {doctor}"
    );
    assert!(!fixed.contains("abandoned"), "{fixed}");
    assert_eq!(
        common::git_in(w.project(), &["rev-parse", "HEAD"]),
        head,
        "{fixed}"
    );
    let out = held.release();
    assert!(out.status.success(), "{}", said(&out));
    assert_ne!(common::git_in(w.project(), &["rev-parse", "HEAD"]), head);
    assert!(!said(&w.run(&["doctor"])).contains("checkout-"));
}

/// A keyless commit killed once marked, then a commit made by hand of what
/// it had staged: no verb can finish it, so doctor names both the verb that
/// finishes such a write and `--abandon-interrupted`, and that flag ends it,
/// leaving the checkout as it stands, after which the lock commits cleanly.
#[test]
fn an_unfinishable_keyless_commit_is_named_by_doctor_and_ended_by_abandon_interrupted() {
    let w = weave();
    w.member_moves();
    w.left_killed();
    common::git_in(
        w.project(),
        &["commit", "-q", "--allow-empty", "-m", "by hand"],
    );
    let by_hand = common::git_in(w.project(), &["rev-parse", "HEAD"]);

    let doctor = w.run(&["doctor"]);
    let status = said(&w.run(&["status"]));

    let reported = said(&doctor);
    assert!(!doctor.status.success(), "{reported}");
    assert!(
        reported.contains("checkout-interrupted keyless"),
        "{reported}"
    );
    for text in [&reported, &status] {
        assert!(text.contains("`rwv lock --commit`"), "{text}");
        assert!(
            text.contains("`rwv doctor --fix --abandon-interrupted`"),
            "{text}"
        );
        assert!(!text.contains("busy"), "{text}");
    }
    let unconsented = said(&w.run(&["doctor", "--fix"]));
    assert!(
        unconsented.contains("checkout-interrupted keyless"),
        "{unconsented}"
    );

    let out = w.run(&["doctor", "--fix", "--abandon-interrupted"]);

    let fixed = said(&out);
    assert!(fixed.contains("abandoned"), "{fixed}");
    assert_eq!(
        common::git_in(w.project(), &["rev-parse", "HEAD"]),
        by_hand,
        "{fixed}"
    );
    assert!(!said(&w.run(&["doctor"])).contains("checkout-"));
    let out = w.run(&["lock", "--commit"]);
    assert!(out.status.success(), "{}", said(&out));
    let lib_head = common::git_in(w.lib(), &["rev-parse", "HEAD"]);
    assert!(
        common::git_in(w.project(), &["show", "HEAD:rwv.lock"]).contains(&lib_head),
        "{}",
        said(&out)
    );
    assert_eq!(common::git_in(w.project(), &["status", "--porcelain"]), "");
}

/// A pre-commit hook that writes to its standard output and error, as hooks do, once
/// a line comes to `say`, and waits for one to `go`.
#[cfg(unix)]
struct Waits {
    started: PathBuf,
    say: PathBuf,
    said: PathBuf,
    go: PathBuf,
}

#[cfg(unix)]
fn a_hook_waits(w: &Weave) -> Waits {
    let started = w.scratch.join("hook-started");
    let say = w.scratch.join("hook-say");
    let said = w.scratch.join("hook-said");
    let go = w.scratch.join("hook-go");
    for fifo in [&say, &go] {
        let made = crate::common::cleared_env::command("mkfifo")
            .arg(fifo)
            .status()
            .unwrap();
        assert!(made.success(), "mkfifo {}", fifo.display());
    }
    common::write_executable(
        &w.hooks.join("pre-commit"),
        format!(
            "#!/bin/sh\ntouch '{}'\nread _ < '{}'\necho checking\necho checked >&2\ntouch '{}'\nread _ < '{}'\n",
            started.display(),
            say.display(),
            said.display(),
            go.display()
        ),
    );
    Waits {
        started,
        say,
        said,
        go,
    }
}

#[cfg(unix)]
fn until_the_hook_runs(process: &mut std::process::Child, hook: &Waits) {
    common::waiting::wait_until_ready(
        process,
        Duration::from_secs(60),
        "the hook ran",
        || hook.started.exists(),
        common::waiting::piped_output,
    );
}

/// The git that an earlier release led as it commits `rwv.toml`, in the hook still
/// once that rwv was killed. A line to the FIFO this returns lets git end.
#[cfg(unix)]
fn git_runs_on(w: &Weave) -> PathBuf {
    use std::os::unix::process::CommandExt;
    let hook = a_hook_waits(w);
    w.edits_the_manifest();
    common::git_in(w.project(), &["add", "-u"]);
    let index = w.scratch.join("index");
    std::fs::copy(w.project().join(".git").join("index"), &index).unwrap();
    let mut git = common::git()
        .args(["commit", "-q", "-m", "a setting"])
        .current_dir(w.project())
        .env("GIT_INDEX_FILE", &index)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
    until_the_hook_runs(&mut git, &hook);
    commit_begun_by_an_earlier_release(&w.project(), Some(git.id()));
    std::fs::write(&hook.say, "say\n").unwrap();
    std::thread::spawn(move || git.wait());
    hook.go
}

/// The git that `rwv doctor --fix` leads as it commits goes on once that rwv is
/// killed, though its hook writes to a pipe nobody reads any more, and ends the commit.
#[cfg(unix)]
#[test]
fn the_git_of_a_killed_rwv_ends_its_commit() {
    let w = weave();
    let hook = a_hook_waits(&w);
    let mut rwv = w
        .declares_the_driver()
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let head = common::git_in(w.project(), &["rev-parse", "HEAD"]);
    until_the_hook_runs(&mut rwv, &hook);
    rwv.kill().unwrap();
    rwv.wait().unwrap();
    std::fs::write(&hook.say, "say\n").unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let until = |is_so: &dyn Fn() -> bool, what: &str| {
        while !is_so() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    until(&|| hook.said.exists(), "the hook did not outlive its rwv");
    std::fs::write(&hook.go, "go\n").unwrap();
    let has_moved = || common::git_in(w.project(), &["rev-parse", "HEAD"]) != head;
    until(&has_moved, "git did not end the commit");
}

/// The rwv a commit runs under killed while git runs, held in a hook: busy
/// while git runs, naming that process, and interrupted, naming the verb
/// that finishes it, once git has exited.
#[cfg(unix)]
#[test]
fn a_commit_whose_rwv_was_killed_reads_busy_while_git_runs_and_interrupted_after() {
    let w = weave();
    let go = git_runs_on(&w);
    let head = common::git_in(w.project(), &["rev-parse", "HEAD"]);

    let doctor = said(&w.run(&["doctor"]));
    let status = said(&w.run(&["status"]));
    let fixed = said(&w.run(&["doctor", "--fix", "--abandon-interrupted"]));

    let marker = std::fs::read_to_string(w.marker()).unwrap_or_default();
    let ps = crate::common::cleared_env::command("ps")
        .args(["-eo", "pid,pgid,stat,args"])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter(|l| l.contains("git") || l.contains("pre-commit") || l.contains("sleep"))
                .map(|l| format!("{l}\n"))
                .collect::<String>()
        })
        .unwrap_or_default();
    for (verb, text) in [("doctor", &doctor), ("status", &status), ("fix", &fixed)] {
        assert!(
            text.contains("still runs"),
            "{verb}: {text}\nmarker: {marker}\nps:\n{ps}"
        );
        assert!(!text.contains("interrupted write"), "{verb}: {text}");
    }
    assert!(doctor.contains("checkout-busy left-running"), "{doctor}");
    assert!(!fixed.contains("abandoned"), "{fixed}");

    std::fs::write(&go, "go\n").unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let doctor = loop {
        let doctor = said(&w.run(&["doctor"]));
        if !doctor.contains("checkout-busy") {
            break doctor;
        }
        assert!(Instant::now() < deadline, "git never exited: {doctor}");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(doctor.contains("checkout-interrupted keyless"), "{doctor}");
    assert!(doctor.contains("`rwv lock --commit`"), "{doctor}");
    assert_ne!(
        common::git_in(w.project(), &["rev-parse", "HEAD"]),
        head,
        "git finished the commit rwv started"
    );
}

/// Two readers of a marker whose writer is gone both read interrupted:
/// neither probe makes the other read busy.
#[test]
fn two_readers_of_a_dead_marker_both_read_interrupted() {
    let w = weave();
    w.member_moves();
    w.left_killed();

    let root = w.root.clone();
    let readers: Vec<_> = (0..4)
        .map(|_| {
            let root = root.clone();
            std::thread::spawn(move || {
                said(
                    &common::rwv()
                        .args(["doctor"])
                        .current_dir(&root)
                        .output()
                        .unwrap(),
                )
            })
        })
        .collect();

    for reader in readers {
        let text = reader.join().unwrap();
        assert!(text.contains("checkout-interrupted keyless"), "{text}");
        assert!(!text.contains("checkout-busy"), "{text}");
    }
}

const WITHHOLD: (&str, &str) = ("RWV_TEST_WITHHOLD", "advisory-lock");

impl Weave {
    /// `rwv args` with no file locks, returning once its process reads gone
    /// to the next verb that judges the hold.
    fn run_lockless(&self, args: &[&str]) -> Output {
        let child = common::rwv_std()
            .args(args)
            .current_dir(&self.root)
            .env(WITHHOLD.0, WITHHOLD.1)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let out = child.wait_with_output().unwrap();
        common::wait_until_gone(pid);
        out
    }

    fn held_commit_lockless(&self) -> common::pause::Paused {
        let mut rwv = self.declares_the_driver();
        rwv.env(WITHHOLD.0, WITHHOLD.1);
        self.held_as_it_commits(rwv)
    }

    fn marker(&self) -> PathBuf {
        self.project().join(".git").join("rwv-marker")
    }
}

/// On a filesystem with no advisory locks the marker's holder decides: busy
/// while that process runs on this host, interrupted once it is killed.
#[test]
fn with_no_file_locks_a_live_holder_reads_busy_and_a_killed_one_interrupted() {
    let w = weave();
    let held = w.held_commit_lockless();
    let pid = held.pid().to_string();

    let doctor = said(&w.run_lockless(&["doctor"]));
    let fixed = said(&w.run_lockless(&["doctor", "--fix", "--abandon-interrupted"]));

    assert!(doctor.contains("checkout-busy rwv"), "{doctor}");
    assert!(doctor.contains(&format!("process {pid}")), "{doctor}");
    assert!(!fixed.contains("abandoned"), "{fixed}");
    killed(held);
    let doctor = said(&w.run_lockless(&["doctor"]));
    assert!(doctor.contains("checkout-interrupted keyless"), "{doctor}");
    assert!(!doctor.contains("checkout-busy"), "{doctor}");
}

/// A holder on another host, on a filesystem with no advisory locks, is
/// never shown gone from here: doctor reads busy naming the host and
/// `--release-unreachable-claims`, abandoning writes nothing, and the
/// release makes the write read interrupted, for the flag that ends it.
#[test]
fn a_holder_on_another_host_reads_busy_until_released_then_interrupted() {
    let w = weave();
    w.member_moves();
    w.left_killed();
    let marker = std::fs::read_to_string(w.marker()).unwrap();
    let mut body: serde_json::Value = serde_json::from_str(&marker).unwrap();
    body["holder"] = "pid 4242 host a-host-gone-elsewhere\n".into();
    // a marker another host wrote: no verb here writes one naming another host
    std::fs::write(w.marker(), serde_json::to_vec(&body).unwrap()).unwrap();
    let head = common::git_in(w.project(), &["rev-parse", "HEAD"]);

    let doctor = said(&w.run_lockless(&["doctor"]));
    let abandoned = said(&w.run_lockless(&["doctor", "--fix", "--abandon-interrupted"]));

    assert!(doctor.contains("checkout-busy other-host"), "{doctor}");
    assert!(doctor.contains("a-host-gone-elsewhere"), "{doctor}");
    let project = w.project();
    let line = format!(
        "--release-unreachable-claims {}",
        repoweave::path_spelling::command_word(&project)
    );
    assert!(doctor.contains(&line), "{doctor}");
    assert!(!doctor.contains("checkout-interrupted"), "{doctor}");
    assert!(!abandoned.contains("abandoned"), "{abandoned}");
    assert_eq!(common::git_in(w.project(), &["rev-parse", "HEAD"]), head);

    let elsewhere = w.run_lockless(&[
        "doctor",
        "--fix",
        "--release-unreachable-claims",
        w.root.join("nowhere").to_str().unwrap(),
    ]);
    assert!(!elsewhere.status.success(), "{}", said(&elsewhere));
    assert!(
        said(&elsewhere).contains("names no claim file or checkout hold"),
        "{}",
        said(&elsewhere)
    );
    assert!(
        said(&w.run_lockless(&["doctor"])).contains("checkout-busy other-host"),
        "a value naming another path releases nothing"
    );

    let released = said(&w.run_lockless(&[
        "doctor",
        "--fix",
        "--release-unreachable-claims",
        project.to_str().unwrap(),
    ]));

    assert!(released.contains("released it"), "{released}");
    let again = w.run_lockless(&[
        "doctor",
        "--fix",
        "--release-unreachable-claims",
        project.to_str().unwrap(),
    ]);
    assert!(
        said(&again).contains("already released; nothing to do"),
        "{}",
        said(&again)
    );
    let doctor = said(&w.run_lockless(&["doctor"]));
    assert!(doctor.contains("checkout-interrupted keyless"), "{doctor}");
    let ended = said(&w.run_lockless(&["doctor", "--fix", "--abandon-interrupted"]));
    assert!(ended.contains("abandoned"), "{ended}");
    assert!(!said(&w.run_lockless(&["doctor"])).contains("checkout-"));
}

/// The release flag's help names each finding it releases.
#[test]
fn the_release_flag_help_names_the_checkout_hold_it_releases() {
    let w = weave();
    let help = said(&w.run_lockless(&["doctor", "--help"]));
    let flag = help
        .split("--release-unreachable-claims")
        .nth(1)
        .unwrap_or_else(|| panic!("no release flag in the help:\n{help}"));
    let flag = flag.split("\n      --").next().unwrap_or(flag);
    assert!(flag.contains("claim-holder-unreachable"), "{flag}");
    assert!(flag.contains("checkout-busy other-host"), "{flag}");
}

/// The writer killed, then two recoverers at once: one ends the write, the
/// other reads it busy or finds nothing left to do; neither writes over the
/// other, and no write stands after.
#[test]
fn two_recoverers_of_one_killed_write_never_both_write() {
    let w = weave();
    w.member_moves();
    w.left_killed();

    let root = w.root.clone();
    let recoverers: Vec<_> = (0..2)
        .map(|_| {
            let root = root.clone();
            std::thread::spawn(move || {
                common::rwv()
                    .args(["doctor", "--fix", "--abandon-interrupted"])
                    .current_dir(&root)
                    .output()
                    .unwrap()
            })
        })
        .collect();
    let outs: Vec<String> = recoverers
        .into_iter()
        .map(|r| said(&r.join().unwrap()))
        .collect();

    let abandoned = outs.iter().filter(|o| o.contains("abandoned")).count();
    assert_eq!(abandoned, 1, "{outs:#?}");
    assert!(
        !said(&w.run(&["doctor"])).contains("checkout-"),
        "{outs:#?}"
    );
    assert!(!w.marker().exists(), "{outs:#?}");
}

/// A post-commit hook that leaves a job running in git's group, and git's
/// own detached `gc --auto`: once git has exited the checkout reads neither
/// busy nor interrupted, and the next write takes it at once.
#[cfg(unix)]
#[test]
fn a_job_a_hook_leaves_running_holds_nothing_once_git_exits() {
    let w = weave();
    w.member_moves();
    let job_ran = w.scratch.join("job-ran");
    common::write_executable(
        &w.hooks.join("post-commit"),
        format!(
            "#!/bin/sh\n[ -e '{ran}' ] && exit 0\n(sleep 120) >/dev/null 2>&1 </dev/null &\necho $! > '{ran}'\n",
            ran = job_ran.display()
        ),
    );
    common::git_in(w.project(), &["config", "gc.auto", "1"]);
    for key in ["gc.autoDetach", "maintenance.autoDetach"] {
        common::git_in(w.project(), &["config", key, "true"]);
    }

    let out = w.run(&["lock", "--commit"]);

    assert!(out.status.success(), "{}", said(&out));
    let job: u32 = std::fs::read_to_string(&job_ran)
        .expect("the hook's job started")
        .trim()
        .parse()
        .expect("the hook recorded its job's pid");
    let doctor = said(&w.run(&["doctor"]));
    assert!(!doctor.contains("checkout-"), "{doctor}");
    w.member_moves();
    let out = w.run(&["lock", "--commit"]);
    assert!(out.status.success(), "{}", said(&out));
    assert!(
        common::job::alive(job),
        "a write waited for the hook's job to end"
    );
    let _ = crate::common::cleared_env::command("kill")
        .arg(job.to_string())
        .status();
}

/// A restore-point restore over a checkout whose writer was killed while its git
/// still runs refuses busy, naming that process, and writes nothing: it
/// never reads the write as cut short and offers no walk-away.
#[cfg(unix)]
#[test]
fn a_backup_restore_over_a_checkout_whose_git_still_runs_refuses_busy() {
    let w = weave();
    w.member_moves();
    w.left_killed();
    let abandoned = said(&w.run(&["doctor", "--fix", "--abandon-interrupted"]));
    let backup = abandoned
        .split("kept as restore point ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_else(|| panic!("no restore point named: {abandoned}"))
        .trim_end_matches(',')
        .to_owned();
    w.member_moves();
    std::fs::remove_file(w.scratch.join("pause")).ok();
    let go = git_runs_on(&w);
    let head = common::git_in(w.project(), &["rev-parse", "HEAD"]);
    let standing = common::git_in(w.project(), &["status", "--porcelain"]);
    let project = format!("projects/{PROJECT}");

    for args in [
        vec!["restore-point", "restore", &project, &backup, "--whole"],
        vec!["restore-point", "restore", &project, &backup],
    ] {
        let out = w.run(&args);

        let text = said(&out);
        common::cli::refused(&out, repoweave::refusal::RefusalKind::CheckoutBusy);
        assert!(text.contains("still runs"), "{args:?}: {text}");
        assert!(!text.contains("cut short there"), "{args:?}: {text}");
        assert_eq!(common::git_in(w.project(), &["rev-parse", "HEAD"]), head);
        assert_eq!(
            common::git_in(w.project(), &["status", "--porcelain"]),
            standing
        );
    }
    std::fs::write(&go, "go\n").unwrap();
}

/// What a hook prints reaches the operator once git exits: a pre-commit
/// hook that refuses a bracketed commit is named by what it said on both
/// streams.
#[cfg(unix)]
#[test]
fn a_refusing_hooks_output_reaches_the_operator_after_git_exits() {
    let w = weave();
    w.member_moves();
    common::write_executable(
        &w.hooks.join("pre-commit"),
        "#!/bin/sh\necho 'lint: 3 files checked'\necho 'lint: trailing space in rwv.lock' >&2\nexit 1\n",
    );

    let out = w.run(&["lock", "--commit"]);

    let text = said(&out);
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("lint: trailing space in rwv.lock"), "{text}");
    assert!(text.contains("lint: 3 files checked"), "{text}");
}

/// The violations of `kind` a `doctor --json` run reports, as their sub-kind
/// and the absolute path they name.
#[cfg(unix)]
fn findings(out: &Output, kind: &str) -> Vec<(String, String)> {
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    json["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["kind"] == kind)
        .map(|v| {
            (
                v["sub_kind"].as_str().unwrap_or_default().to_owned(),
                v["absolute_path"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

/// A git commit killed while it holds its in-use mark leaves the mark: doctor
/// reads the checkout busy by it and says to remove it once no VCS command
/// runs there; removed, the checkout reads free.
#[cfg(unix)]
#[test]
fn a_mark_a_killed_git_leaves_reads_busy_until_it_is_removed_as_doctor_says() {
    use std::os::unix::process::CommandExt;
    let w = weave();
    let project = w.project().to_path_buf();
    std::fs::write(project.join(".gitignore"), "*.code-workspace\nby-hand\n").unwrap();
    let started = w.scratch.join("hook-started");
    common::write_executable(
        &w.hooks.join("pre-commit"),
        format!("#!/bin/sh\ntouch '{}'\nexec sleep 600\n", started.display()),
    );
    let mut git = common::git()
        .args(["commit", "-a", "-qm", "by hand"])
        .current_dir(&project)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
    common::waiting::wait_until_ready(
        &mut git,
        Duration::from_secs(60),
        "the hook ran",
        || started.exists(),
        common::waiting::piped_output,
    );
    let group = nix::unistd::Pid::from_raw(i32::try_from(git.id()).unwrap());
    nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL).unwrap();
    git.wait().unwrap();
    let mark = project.join(".git").join("index.lock");
    assert!(mark.exists(), "fixture check: the killed git left its mark");

    let busy = findings(&w.run(&["doctor", "--json"]), "checkout-busy");
    let at = repoweave::path_spelling::resolve(&project)
        .unwrap()
        .display()
        .to_string();
    assert_eq!(busy, vec![("vcs-mark".to_owned(), at)], "{busy:?}");
    let text = said(&w.run(&["doctor"]));
    assert!(
        text.contains("checkout-busy")
            && text.contains("remove it once no VCS command runs there, then run the same command"),
        "{text}"
    );

    std::fs::remove_file(&mark).unwrap();

    let after = w.run(&["doctor", "--json"]);
    assert!(
        findings(&after, "checkout-busy").is_empty(),
        "{}",
        said(&after)
    );
}
