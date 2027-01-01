//! `rwv member add` as one change: what a kill leaves of it, what somebody has in
//! a clone that it takes, and what it says of an address with a password in it.

use std::path::{Path, PathBuf};

use repoweave::refusal::RefusalKind;

#[cfg(unix)]
use super::member_place_test::hook;
use super::member_place_test::{commits_file, files_below, objects_of, origin, write};
use crate::common;
use crate::common::cli::{self, refused};

const LIB: &str = "local/acme/lib";
const PROJECT: &str = "projects/demo";

struct Weave {
    tmp: tempfile::TempDir,
    ws: PathBuf,
    url: String,
}

impl Weave {
    /// The project `demo` with no member, and a remote whose url places it at `LIB`.
    fn new() -> Self {
        let tmp = common::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(ws.join("projects")).unwrap();
        cli::succeed(&["init", "demo", "--history", "linear"], &ws);
        let url = origin(tmp.path(), "acme/lib");
        Self { tmp, ws, url }
    }

    fn workweave(&self) -> PathBuf {
        cli::succeed(&["workweave", "create", "feat"], &self.ws);
        self.tmp.path().join(".workweaves/demo--feat")
    }

    fn clones_by_hand(&self) -> PathBuf {
        common::git_in(&self.ws, &["clone", "--quiet", &self.url, LIB]);
        common::under(&self.ws, LIB)
    }

    /// Have the remote's branch hold `files` too.
    #[cfg(unix)]
    fn remote_holds(&self, files: &[(&str, &str)]) {
        let at = self.tmp.path().join("fills");
        common::git_in(
            self.tmp.path(),
            &["clone", "--quiet", &self.url, at.to_str().unwrap()],
        );
        for (path, text) in files {
            write(at.join(path), text);
        }
        common::git_in(&at, &["add", "-A"]);
        common::git_in(&at, &["commit", "-qm", "files"]);
        common::git_in(&at, &["push", "-q", "origin", "HEAD"]);
        std::fs::remove_dir_all(&at).unwrap();
    }
}

#[cfg(unix)]
fn said(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned() + &String::from_utf8_lossy(&out.stdout)
}

fn committed(root: &Path, file: &str) -> String {
    let of = format!("HEAD:{file}");
    let ls = common::git_in(root.join(PROJECT), &["ls-tree", "HEAD", file]);
    match ls.is_empty() {
        true => String::new(),
        false => common::git_in(root.join(PROJECT), &["show", &of]),
    }
}

/// Whether the clone stands, the checkout at `root`, the entry in the file, and the
/// entry and the pin in the commit.
#[cfg(all(unix, feature = "test-pause"))]
fn stands(weave: &Weave, root: &Path) -> [bool; 5] {
    // No file stands in the moment between the old text and the new one.
    let file = std::fs::read_to_string(root.join(PROJECT).join("rwv.toml")).unwrap_or_default();
    [
        common::under(&weave.ws, LIB).join(".git").exists(),
        common::under(root, LIB).join(".git").exists(),
        file.contains(LIB),
        committed(root, "rwv.toml").contains(LIB),
        committed(root, "rwv.lock").contains(LIB),
    ]
}

/// Killed before each thing that it does, the next command ends it: all of the
/// member is there or nothing, and the same line does the rest.
#[cfg(all(unix, feature = "test-pause"))]
fn is_whole_or_not_at_all(is_in_workweave: bool) {
    const AT_ONCE: usize = 4;
    let killed_before = |nth: usize| {
        let weave = Weave::new();
        let root = match is_in_workweave {
            true => weave.workweave(),
            false => weave.ws.clone(),
        };
        let args = ["member", "add", &weave.url, "--no-materialize"];
        let mut cmd = common::rwv_std();
        cmd.args(args).current_dir(&root);
        let pause = weave.tmp.path().join("pause");
        let held = common::pause::Paused::spawn(cmd, &format!("effect-{nth}"), &pause).ok()?;
        held.kill();
        let left = stands(&weave, &root);

        let told = cli::describe(&cli::succeed(&["lock"], &root));

        let ended = stands(&weave, &root);
        let is_whole = [[true; 5], [false; 5]].contains(&ended);
        assert!(is_whole, "{nth}: {left:?}, then {ended:?}\n{told}");
        cli::succeed(&args, &root);
        assert_eq!(stands(&weave, &root), [true; 5], "{nth}");
        let status = common::git_in(root.join(PROJECT), &["status", "--porcelain"]);
        assert_eq!(status, "", "{nth}");
        Some(left)
    };
    let left: Vec<[bool; 5]> = std::thread::scope(|scope| {
        let each = |first| {
            move || {
                (first..)
                    .step_by(AT_ONCE)
                    .map_while(killed_before)
                    .collect()
            }
        };
        let runs = (1..=AT_ONCE).map(|first| scope.spawn(each(first)));
        let runs: Vec<std::thread::ScopedJoinHandle<'_, Vec<_>>> = runs.collect();
        runs.into_iter()
            .flat_map(|run| run.join().unwrap())
            .collect()
    });
    let is_between = |left: &&[bool; 5]| left[0] && left[1] && !left[3];
    let between = left.iter().filter(is_between).count();
    assert!(
        between > 0,
        "no kill came between the clone and the commit: {left:?}"
    );
}

#[cfg(all(unix, feature = "test-pause"))]
#[test]
fn an_add_killed_before_any_of_its_effects_is_ended_by_the_next_command() {
    is_whole_or_not_at_all(false);
}

#[cfg(all(unix, feature = "test-pause"))]
#[test]
fn an_add_in_a_workweave_killed_before_any_of_its_effects_is_ended_too() {
    is_whole_or_not_at_all(true);
}

/// A folder with a program `name` in it that does what `script` says first, and is
/// what `PATH` has of that name after it.
#[cfg(unix)]
pub(super) fn stands_in_for(dir: &Path, name: &str, script: &str) -> std::ffi::OsString {
    let path = std::env::var_os("PATH").unwrap();
    std::fs::create_dir_all(dir).unwrap();
    let text = format!(
        "#!/bin/sh\n{script}\nPATH='{}' exec {name} \"$@\"\n",
        path.to_str().unwrap()
    );
    common::write_executable(&dir.join(name), text);
    let dirs = std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(&path));
    std::env::join_paths(dirs).unwrap()
}

#[cfg(unix)]
fn run_with_path(args: &[&str], root: &Path, path: &std::ffi::OsStr) -> std::process::Output {
    let mut cmd = common::rwv_std();
    cmd.args(args).current_dir(root).env("PATH", path);
    cmd.output().unwrap()
}

/// Each role is where `rwv workweave create` has it, by the branch that the workweave is
/// on, and no other branch is made.
#[test]
fn a_member_that_is_added_in_a_workweave_is_on_the_branch_of_that() {
    let onto = |flags: &[&str], role: &str| {
        let weave = Weave::new();
        cli::succeed(
            &[&["workweave", "create", "feat"], flags].concat(),
            &weave.ws,
        );
        let at = weave.tmp.path().join(".workweaves/demo--feat");
        cli::succeed(&["member", "add", &weave.url, "--role", role], &at);
        let (lib, clone) = (common::under(&at, LIB), common::under(&weave.ws, LIB));
        let all = ["branch", "--format=%(refname:short)"];
        let branches = common::git_in(&clone, &all).replace("main", "");
        let on = common::git_in(&lib, &["branch", "--show-current"]);
        assert_eq!(branches.trim(), on, "{flags:?} {role}");
        let tip = common::git_in(&clone, &["rev-parse", "main"]);
        assert_eq!(common::git_in(&lib, &["rev-parse", "HEAD"]), tip);
        let said = cli::describe(&cli::succeed(&["update"], &at));
        assert_eq!(
            common::git_in(&lib, &["branch", "--show-current"]),
            on,
            "{said}"
        );
        on
    };

    assert_eq!(onto(&[], "owned"), "demo--feat");
    assert_eq!(onto(&["--new-branch", "fix"], "owned"), "fix");
    assert_eq!(onto(&["--new-branch", "fix"], "fork"), "fix");
    assert_eq!(onto(&["--new-branch", "fix"], "dependency"), "");
    assert_eq!(
        onto(&["--new-branch", "release", "--declared"], "owned"),
        ""
    );
    assert_eq!(onto(&["--detach", "main"], "owned"), "");
}

/// Killed while the clone comes, nothing of it is in the member's place, and the
/// same line adds it.
#[cfg(unix)]
#[test]
fn an_add_killed_as_it_clones_leaves_nothing_in_the_place() {
    let weave = Weave::new();
    let path = stands_in_for(
        &weave.tmp.path().join("bin"),
        "git",
        "case \" $* \" in *\" clone \"*)\n  for at; do :; done\n  mkdir -p \"$at/.git\"\n  \
         kill -9 $PPID\n  exit 1;;\nesac",
    );
    let args = ["member", "add", &weave.url];

    let out = run_with_path(&args, &weave.ws, &path);

    assert_eq!(out.status.code(), None, "{}", cli::describe(&out));
    let place = common::under(&weave.ws, LIB);
    assert!(!place.exists());
    assert!(!committed(&weave.ws, "rwv.toml").contains(LIB));
    cli::succeed(&args, &weave.ws);
    assert!(place.join(".git").is_dir());
    assert!(committed(&weave.ws, "rwv.lock").contains(LIB));
}

/// Killed as cargo runs, the clone and the files stand, and the same line commits.
#[cfg(unix)]
#[test]
fn an_add_killed_as_a_tool_runs_is_committed_by_the_same_line() {
    let weave = Weave::new();
    weave.remote_holds(&[
        (
            "Cargo.toml",
            "[package]\nname = \"lib\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        ("src/lib.rs", ""),
    ]);
    let path = stands_in_for(
        &weave.tmp.path().join("bin"),
        "cargo",
        "case \" $* \" in *\" --version \"*|*\" -V \"*) ;; *) kill -9 $PPID; exit 1;; esac",
    );
    let args = ["member", "add", &weave.url];

    let out = run_with_path(&args, &weave.ws, &path);

    assert_eq!(out.status.code(), None, "{}", cli::describe(&out));
    assert!(common::under(&weave.ws, LIB).join(".git").is_dir());
    let project = weave.ws.join(PROJECT);
    let file = std::fs::read_to_string(project.join("rwv.toml")).unwrap();
    assert!(file.contains(LIB) && !committed(&weave.ws, "rwv.toml").contains(LIB));
    cli::succeed(&args, &weave.ws);
    for file in ["rwv.toml", "rwv.lock", "Cargo.toml"] {
        assert!(committed(&weave.ws, file).contains(LIB), "{file}");
    }
    assert_eq!(common::git_in(&project, &["status", "--porcelain"]), "");
}

/// What somebody has in the clone that is taken stays as it stands, whatever git
/// makes of it, and no text of a file that git ignores is kept by rwv.
#[test]
fn whatever_somebody_has_in_the_clone_stays_as_it_stands() {
    const IGNORED: &str = "made-up-text-of-an-ignored-file";
    let weave = Weave::new();
    let clone = weave.clones_by_hand();
    commits_file(&clone, "one");
    common::git_in(&clone, &["branch", "side"]);
    commits_file(&clone, "two");
    write(clone.join("both.txt"), "stashed");
    common::git_in(&clone, &["stash", "-q"]);
    let beside = weave.tmp.path().join("beside");
    let beside = beside.to_str().unwrap();
    common::git_in(&clone, &["worktree", "add", "-q", "-b", "theirs", beside]);
    common::git_in(&clone, &["checkout", "-q", "side"]);
    commits_file(&clone, "three");
    let rebase = common::git()
        .args(["rebase", "-q", "main"])
        .current_dir(&clone)
        .output()
        .unwrap();
    assert!(!rebase.status.success(), "the rebase stops");
    write(clone.join("both.txt"), "resolved by half");
    write(clone.join("new/untracked.txt"), "untracked");
    write(clone.join(".git/info/exclude"), "*.secret\n");
    write(clone.join("deep/a.secret"), IGNORED);
    let state = || {
        let asked = [
            &["status", "--short", "--branch", "--ignored"][..],
            &["stash", "list", "-p"],
            &["rev-parse", "REBASE_HEAD", "main", "side", "theirs"],
        ];
        asked.map(|args| common::git_in(&clone, args))
    };
    let (had, stood) = (files_below(&clone), state());

    cli::succeed(&["member", "add", "--adopt", LIB], &weave.ws);

    assert!(committed(&weave.ws, "rwv.toml").contains(LIB));
    assert_eq!(files_below(&clone), had);
    assert_eq!(state(), stood);
    assert_eq!(common::git_in(beside, &["status", "--porcelain"]), "");
    for repo in [clone.clone(), weave.ws.join(PROJECT)] {
        assert!(!objects_of(&repo).contains(IGNORED), "{}", repo.display());
    }
}

/// A file somebody edited in the clone that is taken as a reference stays writable
/// for them, and is named.
#[cfg(unix)]
#[test]
fn an_edited_file_of_a_clone_that_is_taken_for_reference_stays_writable_and_is_named() {
    use std::os::unix::fs::PermissionsExt;
    let weave = Weave::new();
    weave.remote_holds(&[("edited.txt", "theirs\n"), ("left.txt", "theirs\n")]);
    let clone = weave.clones_by_hand();
    write(clone.join("edited.txt"), "mine\n");
    let args = ["member", "add", "--adopt", LIB, "--role", "reference"];

    let out = cli::run(&args, &weave.ws);

    assert_eq!(out.status.code(), Some(3), "{}", cli::describe(&out));
    assert!(said(&out).contains("edited.txt"), "{}", said(&out));
    let is_writable = |name: &str| {
        let meta = std::fs::metadata(clone.join(name)).unwrap();
        meta.permissions().mode() & 0o200 != 0
    };
    assert!(is_writable("edited.txt") && !is_writable("left.txt"));
    let text = std::fs::read_to_string(clone.join("edited.txt")).unwrap();
    assert_eq!(text, "mine\n");
    assert!(committed(&weave.ws, "rwv.toml").contains(LIB));
}

/// While a rebase is stopped in it a clone that is taken for reference stays as it is,
/// and is named.
#[cfg(unix)]
#[test]
fn a_clone_with_a_stopped_rebase_is_taken_for_reference_with_its_files_as_they_are() {
    let weave = Weave::new();
    let clone = weave.clones_by_hand();
    commits_file(&clone, "one");
    common::git_in(&clone, &["branch", "side"]);
    commits_file(&clone, "two");
    common::git_in(&clone, &["checkout", "-q", "side"]);
    commits_file(&clone, "three");
    let mut rebase = common::git();
    rebase.args(["rebase", "-q", "main"]).current_dir(&clone);
    assert!(!rebase.output().unwrap().status.success());
    let had = files_below(&clone);
    let args = ["member", "add", "--adopt", LIB, "--role", "reference"];

    let out = cli::run(&args, &weave.ws);

    assert_eq!(out.status.code(), Some(3), "{}", cli::describe(&out));
    assert!(said(&out).contains("is stopped there"), "{}", said(&out));
    assert_eq!(files_below(&clone), had);
    let meta = std::fs::metadata(clone.join("both.txt")).unwrap();
    assert!(!meta.permissions().readonly());
    common::git_in(&clone, &["rebase", "--abort"]);
}

/// A workweave's checkout has what the commit has, and so the files that are written
/// for it go by that, and not by what somebody has in the clone meanwhile.
#[test]
fn what_is_uncommitted_in_the_clone_is_no_part_of_the_workweaves_files() {
    let weave = Weave::new();
    let root = weave.workweave();
    let clone = weave.clones_by_hand();
    write(
        clone.join("Cargo.toml"),
        "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n",
    );

    cli::succeed(&["member", "add", &weave.url], &root);

    let checkout = common::under(&root, LIB);
    assert!(checkout.join(".git").is_file() && !checkout.join("Cargo.toml").exists());
    let written = std::fs::read_to_string(root.join(PROJECT).join("Cargo.toml"));
    assert!(!written.unwrap_or_default().contains(LIB));
    assert!(clone.join("Cargo.toml").is_file());
}

/// `--new` takes no clone of another remote for the one it would make.
#[test]
fn new_refuses_a_clone_of_another_remote_in_its_place() {
    let weave = Weave::new();
    weave.clones_by_hand();
    let upstreams = weave.tmp.path().join("upstreams");
    std::fs::create_dir(&upstreams).unwrap();
    let root = format!("root={}", upstreams.display());

    let out = cli::run(
        &["member", "add", LIB, "--new", "--param", &root],
        &weave.ws,
    );

    refused(&out, RefusalKind::ForeignCloneAtPlacement);
    assert!(!upstreams.join("acme").exists());
    assert!(!committed(&weave.ws, "rwv.toml").contains(LIB));
}

/// A clone with no remote is nobody else's, and `--new` takes it.
#[test]
fn new_takes_a_clone_that_has_no_remote() {
    let weave = Weave::new();
    let clone = weave.clones_by_hand();
    common::git_in(&clone, &["remote", "remove", "origin"]);
    let upstreams = weave.tmp.path().join("upstreams");
    std::fs::create_dir(&upstreams).unwrap();
    let root = format!("root={}", upstreams.display());

    cli::succeed(
        &["member", "add", LIB, "--new", "--param", &root],
        &weave.ws,
    );

    assert!(committed(&weave.ws, "rwv.toml").contains(LIB));
}

/// What `--new` made goes again where the project refuses the change.
#[cfg(unix)]
#[test]
fn new_leaves_no_upstream_and_no_clone_where_it_is_refused() {
    let weave = Weave::new();
    let upstreams = weave.tmp.path().join("upstreams");
    std::fs::create_dir(&upstreams).unwrap();
    let root = format!("root={}", upstreams.display());
    hook(&weave.ws.join(PROJECT), "pre-commit", "exit 1");
    let args = ["member", "add", LIB, "--new", "--param", &root];

    let out = cli::run(&args, &weave.ws);

    assert_eq!(out.status.code(), Some(1), "{}", cli::describe(&out));
    assert!(said(&out).contains("it removed"), "{}", said(&out));
    assert!(!upstreams.join("acme").exists());
    assert!(!common::under(&weave.ws, "local/acme").exists());
}

/// What somebody pushed to the upstream before it was refused stays.
#[cfg(unix)]
#[test]
fn new_leaves_an_upstream_that_has_commits_by_the_time_it_is_refused() {
    let weave = Weave::new();
    let upstreams = weave.tmp.path().join("upstreams");
    std::fs::create_dir(&upstreams).unwrap();
    let theirs = weave.clones_by_hand();
    let moved = weave.tmp.path().join("theirs");
    std::fs::rename(&theirs, &moved).unwrap();
    let bare = upstreams.join("acme/lib");
    let path = stands_in_for(
        &weave.tmp.path().join("bin"),
        "git",
        &format!(
            "case \" $* \" in *\" clone \"*)\n  cd '{}' && PATH=\"${{PATH#*:}}\" git push -q '{}' \
             HEAD:main\n  exit 1;;\nesac",
            moved.display(),
            bare.display()
        ),
    );
    let root = format!("root={}", upstreams.display());
    let args = ["member", "add", LIB, "--new", "--param", &root];

    let out = run_with_path(&args, &weave.ws, &path);

    assert_eq!(out.status.code(), Some(1), "{}", cli::describe(&out));
    assert!(said(&out).contains("has commits by now"), "{}", said(&out));
    let there = common::git_in(&bare, &["rev-parse", "main"]);
    assert_eq!(there, common::git_in(&moved, &["rev-parse", "HEAD"]));
}

/// The password in an address is in nothing that is printed, and in no command that
/// an entry has as it was typed.
#[cfg(unix)]
#[test]
fn a_password_in_the_address_is_said_nowhere() {
    const SECRET: &str = "made-up-password";
    let weave = Weave::new();
    let url = format!("https://me:{SECRET}@git.example.test/acme/lib.git");
    let add = |url: &str, more: &[&str], settings: &[(&str, &str)]| {
        let mut cmd = common::rwv_std();
        cmd.args(["member", "add", url])
            .args(more)
            .current_dir(&weave.ws)
            .envs(common::git_config_env(settings));
        let out = cmd.output().unwrap();
        assert!(!said(&out).contains(SECRET), "{}", said(&out));
        out
    };
    let elsewhere = format!("url.{}.insteadOf", weave.url);

    let away = add(&url, &[], &[("http.proxy", "http://127.0.0.1:9")]);
    assert_eq!(away.status.code(), Some(1), "{}", cli::describe(&away));
    assert!(said(&away).contains("git.example.test"), "{}", said(&away));
    hook(&weave.ws.join(PROJECT), "pre-commit", "exit 1");
    let kept = add(&url, &[], &[(&elsewhere, &url)]);
    assert_eq!(kept.status.code(), Some(1), "{}", cli::describe(&kept));
    assert!(said(&kept).contains("kept the clone"), "{}", said(&kept));
    hook(&weave.ws.join(PROJECT), "pre-commit", "exit 0");
    let added = add(&url, &[], &[(&elsewhere, &url)]);
    assert!(added.status.success(), "{}", cli::describe(&added));
    let other = url.replace("me:", "you:").replace(SECRET, "another");
    let other = add(&other, &["--role", "fork"], &[]);
    assert_eq!(other.status.code(), Some(1), "{}", cli::describe(&other));

    let log = ["log", "refs/rwv/entries/log", "--format=%B"];
    let entries = common::git_in(weave.ws.join(PROJECT), &log);
    let typed = entries.lines().filter(|line| line.contains("***"));
    assert!(typed.count() > 0, "{entries}");
    let with_args = entries.split("\"args\"").skip(1);
    for args in with_args.map(|rest| rest.split(']').next().unwrap()) {
        assert!(!args.contains(SECRET), "{args}");
    }
}
