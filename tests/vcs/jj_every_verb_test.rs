//! Every verb rwv has, run where it has something to do: what it changed
//! against what its log entry says, and what `rwv undo` does after it.

use super::jj_log_test::{conflicting, entries_of, is_not_undone, primary, project, run_ok, said};
use super::jj_undo_test::{another, at_primary, commit, pushed};
use super::jj_write_race_test::{git, ok, seat_of, write, Landing, APP};
use crate::common;
use crate::common::cleared_env;
use crate::common::cli::describe;
use crate::common::pause::Paused;
use repoweave::cli::during_op::decided;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

type World = BTreeMap<String, String>;

const LIB: &str = "github/acme/lib";
const PROJ: &str = "projects/proj";

struct Fixture {
    l: Landing,
    others: Vec<common::PushWorkspace>,
    /// What stood before the verb a case goes on with.
    began: RefCell<Option<World>>,
}

fn root(l: &Landing) -> PathBuf {
    primary(l).parent().unwrap().to_path_buf()
}

fn bare_named(l: &Landing, name: &str) -> String {
    let bare = root(l).join("remotes/acme").join(format!("{name}.git"));
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    common::init_bare_repo_with_commit(&bare);
    common::file_url(&bare)
}

impl Fixture {
    fn new() -> Self {
        Self::of(Landing::new())
    }

    fn of(l: Landing) -> Self {
        run_ok(&l, &["lock", "--commit"]);
        Self {
            l,
            others: Vec::new(),
            began: RefCell::default(),
        }
    }

    fn at_primary(&self, args: &[&str]) -> &Self {
        ok(&at_primary(&self.l, args));
        self
    }

    fn at_seat(&self, args: &[&str]) -> &Self {
        run_ok(&self.l, args);
        self
    }

    /// The primary with a second member, `lib`, which no seat has.
    fn with_lib(self) -> Self {
        let url = bare_named(&self.l, "lib");
        self.at_primary(&["member", "add", &url]);
        let lib = self.lib();
        assert!(self.primary().join(&lib).is_dir(), "{lib}");
        self
    }

    fn lib(&self) -> String {
        let text = std::fs::read_to_string(project(&self.l).join("rwv.toml")).unwrap();
        let table: toml::Table = text.parse().unwrap();
        let members = table["repositories"].as_table().unwrap();
        members.keys().find(|key| *key != APP).unwrap().clone()
    }

    fn primary(&self) -> PathBuf {
        primary(&self.l)
    }

    fn seat(&self) -> PathBuf {
        self.l.seat.clone()
    }

    fn published(self) -> Self {
        git(&self.l.app, &["push", "-q", "origin", "main"]);
        git(
            &project(&self.l),
            &["push", "-q", "origin", "main", "rwv-records"],
        );
        self
    }

    fn roots(&self) -> Vec<PathBuf> {
        let mut roots = vec![root(&self.l)];
        roots.extend(
            self.others
                .iter()
                .map(|w| repoweave::path_spelling::resolve(w.workspace.parent().unwrap()).unwrap()),
        );
        roots
    }
}

/// `rwv <args>` in `at`.
struct Case {
    f: Fixture,
    at: PathBuf,
    args: Vec<String>,
}

impl Case {
    fn command(&self) -> Command {
        let args: Vec<&str> = self.args.iter().map(String::as_str).collect();
        let mut cmd = self.f.l.rwv(&args);
        cmd.current_dir(&self.at);
        if self.args[..] == ["setup", "claude"] {
            cmd.env("HOME", root(&self.f.l).join("home"));
        }
        cmd
    }
}

fn in_seat(f: Fixture, args: &[&str]) -> Case {
    Case {
        at: f.seat(),
        f,
        args: args.iter().map(ToString::to_string).collect(),
    }
}

fn in_primary(f: Fixture, args: &[&str]) -> Case {
    Case {
        at: f.primary(),
        ..in_seat(f, args)
    }
}

fn stopped(f: &Fixture, at: &Path, args: &[&str]) {
    f.began.replace(Some(world(f)));
    let out = f.l.rwv(args).current_dir(at).output().unwrap();
    assert!(!out.status.success(), "{args:?} was to stop");
}

/// `rwv args` in the primary, whose project refuses the commit it makes.
fn stopped_by_a_hook(f: &Fixture, args: &[&str]) {
    let hooks = root(&f.l).join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    common::write_executable(&hooks.join("pre-commit"), "#!/bin/sh\nexit 1\n");
    let project = project(&f.l);
    git(
        &project,
        &["config", "core.hooksPath", hooks.to_str().unwrap()],
    );
    stopped(f, &f.primary(), args);
    git(&project, &["config", "--unset", "core.hooksPath"]);
}

fn killed(f: &Fixture, at: &Path, args: &[&str], point: &str) {
    f.began.replace(Some(world(f)));
    let mut cmd = f.l.rwv(args);
    cmd.current_dir(at).env_remove("RWV_TEST_PAUSE_IN");
    let hold = root(&f.l).join("hold");
    Paused::spawn(cmd, point, &hold)
        .unwrap_or_else(|e| panic!("{e}"))
        .kill();
    let _ = std::fs::remove_dir_all(hold);
}

fn resolve(repo: &Path, path: &str) {
    write(repo, path, "both\n");
    git(repo, &["add", path]);
}

/// Upstream's own change to a file the primary changed too.
fn diverged_upstream(f: Fixture) -> Fixture {
    let f = f.published();
    let bare = f.l.w.manifest_bares[0].1.clone();
    f.at_primary(&["update", "--remote"]);
    pushed(&f.l, &bare, "a.txt", |_| "theirs\n".to_owned());
    commit(&f.l.app, "a.txt", "ours\n");
    f.at_primary(&["lock", "--commit"]).at_primary(&["fetch"]);
    f
}

/// The upstream project pins a commit of `app` that nobody here has.
fn upstream_ahead() -> Fixture {
    let f = Fixture::new();
    let had = git(&f.l.app, &["rev-parse", "main"]);
    let f = f.published();
    let (bare, project_bare) = (
        f.l.w.manifest_bares[0].1.clone(),
        f.l.w.project_bare.clone(),
    );
    let theirs = pushed(&f.l, &bare, "theirs.txt", |_| "theirs\n".to_owned());
    pushed(&f.l, &project_bare, "rwv.lock", |lock| {
        lock.replace(&had, &theirs)
    });
    f
}

/// The two projects' `notes.txt` differ upstream and here.
fn project_diverged_upstream(f: Fixture) -> Fixture {
    let f = f.published();
    let project_bare = f.l.w.project_bare.clone();
    pushed(&f.l, &project_bare, "notes.txt", |_| "theirs\n".to_owned());
    commit(&project(&f.l), "notes.txt", "ours\n");
    f.at_primary(&["fetch"]);
    f
}

fn without_a_seat() -> Fixture {
    let f = Fixture::new();
    f.at_seat(&["land", "--retire"]);
    f
}

fn at_a_stop() -> Fixture {
    let f = Fixture::of(conflicting().l);
    stopped(&f, &f.seat(), &["land"]);
    f
}

fn with_a_restore_point() -> (Fixture, String) {
    let f = at_a_stop();
    write(&f.seat().join(APP), "a.txt", "half\n");
    f.at_seat(&["abort"]);
    let refs = git(
        &f.l.app,
        &["for-each-ref", "--format=%(refname)", "refs/rwv/backup"],
    );
    let name = refs.lines().next().expect("the abort keeps a point");
    let name = name.strip_prefix("refs/rwv/backup/").unwrap().to_owned();
    (f, name)
}

fn on_another_branch() -> (Fixture, String) {
    let f = Fixture::new();
    let feature = git(&f.seat().join(PROJ), &["branch", "--show-current"]);
    f.at_seat(&["branch", "create", "other"]);
    (f, feature)
}

fn two_projects() -> (Fixture, String) {
    let f = Fixture::new().with_lib();
    f.at_primary(&["init", "tools", "--history", "linear"])
        .at_primary(&["activate", "proj"]);
    let lib = f.lib();
    (f, lib)
}

fn another_weave() -> (Fixture, String) {
    let mut f = Fixture::new();
    let other = common::build_workspace("tools", &[(LIB, "owned")]);
    let from = other.workspace.join("projects/tools");
    f.others.push(other);
    (f, from.to_str().unwrap().to_owned())
}

/// Each run of the verb `spelling`, or none where no case is written for it.
fn cases(spelling: &str) -> Vec<Box<dyn FnOnce() -> Case + Send>> {
    macro_rules! each {
        ($($case:expr),+ $(,)?) => { vec![$(Box::new(move || $case)),+] };
    }
    match spelling {
        "" => each![in_seat(Fixture::new(), &[])],
        "abort" => each![in_seat(at_a_stop(), &["abort"])],
        "activate" => each![{
            let (f, _) = two_projects();
            in_primary(f, &["activate", "tools"])
        }],
        "adopt" => each![{
            let (f, from) = another_weave();
            in_primary(f, &["adopt", &from])
        }],
        "adopt --continue" => each![{
            let (f, from) = another_weave();
            killed(&f, &f.primary(), &["adopt", &from], "adopt-member-moved");
            in_primary(f, &["adopt", "--continue"])
        }],
        "branch create" => each![
            in_seat(Fixture::new(), &["branch", "create", "other"]),
            in_primary(Fixture::new(), &["branch", "create", "other"]),
        ],
        "branch delete" => each![{
            let (f, feature) = on_another_branch();
            f.at_seat(&["switch", &feature]);
            in_seat(f, &["branch", "delete", "other"])
        }],
        "branch list" => each![in_seat(Fixture::new(), &["branch", "list"])],
        "branch rename" => each![in_seat(Fixture::new(), &["branch", "rename", "renamed"])],
        "branch set-history" => {
            each![in_seat(Fixture::new(), &["branch", "set-history", "merge"])]
        }
        "branch set-mode" => {
            each![in_seat(Fixture::new(), &["branch", "set-mode", "declared"])]
        }
        "cherry-pick" => each![{
            let f = Fixture::new();
            let other = seat_of(&f.l.w, "other");
            Case {
                at: other,
                ..in_seat(f, &["cherry-pick", "proj--seat"])
            }
        }],
        "cherry-pick --continue" => each![{
            let f = Fixture::new();
            let other = another(&f.l, "other");
            commit(&other.join(APP), "a.txt", "mine\n");
            let lock = f.l.rwv(&["lock", "--commit"]).current_dir(&other).output();
            ok(&lock.unwrap());
            stopped(&f, &other, &["cherry-pick", "proj--seat"]);
            resolve(&other.join(APP), "a.txt");
            Case {
                at: other,
                ..in_seat(f, &["cherry-pick", "--continue"])
            }
        }],
        "clone" => each![{
            let f = Fixture::new().published();
            let url = common::file_url(&f.l.w.project_bare);
            in_primary(f, &["clone", &url])
        }],
        "completions" => each![in_seat(Fixture::new(), &["completions", "bash"])],
        "doctor" => each![in_primary(Fixture::new(), &["doctor"])],
        "doctor --fix" => each![{
            let f = Fixture::new();
            std::fs::remove_file(project(&f.l).join(".git/rwv-workweave-index")).unwrap();
            in_primary(f, &["doctor", "--fix"])
        }],
        "doctor --migrate" => each![{
            let f = Fixture::new();
            git(
                &project(&f.l),
                &["update-ref", "-d", "refs/heads/rwv-records"],
            );
            in_primary(f, &["doctor", "--migrate"])
        }],
        "explain" => each![in_seat(Fixture::new(), &["explain", "land"])],
        "fetch" => each![in_primary(upstream_ahead(), &["fetch"])],
        "init" => {
            each![in_primary(
                Fixture::new(),
                &["init", "tools", "--history", "linear"]
            )]
        }
        "integration set" => each![{
            let f = Fixture::new();
            commit(&project(&f.l), "NOTES.md", "notes\n");
            in_primary(
                f,
                &[
                    "integration",
                    "set",
                    "static-files",
                    "files",
                    r#"["NOTES.md"]"#,
                ],
            )
        }],
        "integration set-enabled" => each![in_primary(
            Fixture::new(),
            &["integration", "set-enabled", "gita", "true"]
        )],
        "integration swap" => each![in_primary(
            Fixture::new(),
            &["integration", "swap", "npm-workspaces", "pnpm-workspaces"]
        )],
        "land" => each![
            in_seat(Fixture::new(), &["land"]),
            in_seat(Fixture::new(), &["land", "--retire"]),
        ],
        "land --continue" => each![{
            let f = at_a_stop();
            resolve(&f.seat().join(APP), "a.txt");
            in_seat(f, &["land", "--continue"])
        }],
        "leave" => each![
            in_primary(Fixture::new(), &["leave", APP]),
            in_primary(Fixture::new(), &["leave", "--all"]),
        ],
        "lock" => each![
            {
                let f = Fixture::new();
                commit(&f.seat().join(APP), "more.txt", "more\n");
                in_seat(f, &["lock"])
            },
            {
                let f = Fixture::new();
                commit(&f.seat().join(APP), "more.txt", "more\n");
                in_seat(f, &["lock", "--commit"])
            },
        ],
        "lock --merge-driver" => each![{
            let f = Fixture::new();
            let lock = std::fs::read(project(&f.l).join("rwv.lock")).unwrap();
            let files = ["base", "ours", "theirs"].map(|name| {
                let at = root(&f.l).join(name);
                std::fs::write(&at, &lock).unwrap();
                at.to_str().unwrap().to_owned()
            });
            let [base, ours, theirs] = &files;
            in_seat(f, &["lock", "--merge-driver", base, ours, theirs])
        }],
        "log" => each![in_seat(Fixture::new(), &["log"])],
        "materialize" => each![{
            let f = Fixture::new();
            f.at_primary(&["integration", "set-enabled", "gita", "true"]);
            std::fs::remove_file(f.primary().join("gita/repos.csv")).unwrap();
            in_primary(f, &["materialize"])
        }],
        "member add" => each![{
            let f = Fixture::new();
            let url = bare_named(&f.l, "lib");
            in_primary(f, &["member", "add", &url])
        }],
        "member move" => each![{
            let (f, lib) = two_projects();
            in_primary(f, &["member", "move", &lib, "--to", "tools"])
        }],
        "member move --continue" => each![{
            let (f, lib) = two_projects();
            let args = ["member", "move", &lib, "--to", "tools"];
            stopped_by_a_hook(&f, &args);
            in_primary(f, &["member", "move", "--continue"])
        }],
        "member pin" => each![in_primary(
            Fixture::new(),
            &["member", "pin", APP, "HEAD~1", "--commit"]
        )],
        "member place" => each![{
            let f = Fixture::new().with_lib();
            let (lib, url) = (f.lib(), bare_named(&f.l, "elsewhere"));
            f.at_primary(&["member", "set-url", &lib, &url]);
            in_primary(f, &["member", "place", &lib])
        }],
        "member remove" => each![
            {
                let f = Fixture::new().with_lib();
                let lib = f.lib();
                in_primary(f, &["member", "remove", &lib])
            },
            {
                let f = Fixture::new().with_lib();
                let lib = f.lib();
                in_primary(f, &["member", "remove", &lib, "--delete"])
            },
        ],
        "member set-branch" => each![in_primary(
            Fixture::new(),
            &["member", "set-branch", APP, "next", "--new"]
        )],
        "member set-recurse-submodules" => each![in_primary(
            Fixture::new(),
            &["member", "set-recurse-submodules", APP, "false"]
        )],
        "member set-role" => each![{
            let f = Fixture::new().with_lib();
            let lib = f.lib();
            in_primary(f, &["member", "set-role", &lib, "reference"])
        }],
        "member set-url" => each![{
            let f = Fixture::new().with_lib();
            let (lib, url) = (f.lib(), bare_named(&f.l, "elsewhere"));
            in_primary(f, &["member", "set-url", &lib, &url])
        }],
        "member split-branch" => each![{
            let f = Fixture::new();
            f.at_primary(&["branch", "create", "env-x"])
                .at_primary(&["branch", "set-mode", "env-x", "declared"]);
            commit(&f.l.app, "env.txt", "env\n");
            in_primary(f, &["member", "split-branch", APP])
        }],
        "prime" => each![in_seat(Fixture::new(), &["prime"])],
        "pull" => each![
            {
                let f = upstream_ahead();
                f.at_primary(&["fetch"]);
                in_primary(f, &["pull"])
            },
            {
                let f = project_diverged_upstream(without_a_seat());
                in_primary(f, &["pull", "--reset-to-upstream"])
            }
        ],
        "pull --continue" => each![{
            let f = project_diverged_upstream(Fixture::new());
            stopped(&f, &f.primary(), &["pull", "--merge-upstream"]);
            resolve(&project(&f.l), "notes.txt");
            in_primary(f, &["pull", "--continue"])
        }],
        "push" => each![in_primary(Fixture::new(), &["push"])],
        "resolve" => each![in_seat(Fixture::new(), &["resolve"])],
        "restore-point drop" => each![{
            let (f, name) = with_a_restore_point();
            in_seat(f, &["restore-point", "drop", APP, &name])
        }],
        "restore-point list" => each![in_seat(
            with_a_restore_point().0,
            &["restore-point", "list"]
        )],
        "restore-point prune" => each![{
            let f = Fixture::new();
            let point = "refs/rwv/backup/proj--seat/0123456789ab";
            git(&f.l.app, &["update-ref", point, "main"]);
            in_seat(f, &["restore-point", "prune"])
        }],
        "restore-point restore" => each![{
            let (f, name) = with_a_restore_point();
            in_seat(f, &["restore-point", "restore", APP, &name])
        }],
        "restore-point show" => each![{
            let (f, name) = with_a_restore_point();
            in_seat(f, &["restore-point", "show", APP, &name])
        }],
        "setup claude" => each![{
            let f = Fixture::new();
            write(&root(&f.l).join("home"), ".claude/settings.json", "{}\n");
            in_seat(f, &["setup", "claude"])
        }],
        "status" => each![in_seat(Fixture::new(), &["status"])],
        "switch" => each![{
            let (f, feature) = on_another_branch();
            in_seat(f, &["switch", &feature])
        }],
        "sync" => each![
            {
                let f = Fixture::new();
                commit(&f.l.app, "more.txt", "more\n");
                f.at_primary(&["lock", "--commit"]);
                in_seat(f, &["sync"])
            },
            {
                let f = Fixture::new();
                in_seat(f, &["sync", "--reset-to-target", APP])
            }
        ],
        "sync --continue" => each![{
            let f = Fixture::of(conflicting().l);
            stopped(&f, &f.seat(), &["sync"]);
            resolve(&f.seat().join(APP), "a.txt");
            in_seat(f, &["sync", "--continue"])
        }],
        "undo" => each![{
            let f = Fixture::new();
            f.at_seat(&["land"]);
            in_seat(f, &["undo"])
        }],
        "undo --list" => each![in_seat(Fixture::new(), &["undo", "--list"])],
        "update" => each![
            {
                let f = Fixture::new();
                git(&f.seat().join(APP), &["checkout", "-q", "--detach"]);
                in_seat(f, &["update"])
            },
            {
                let f = Fixture::new().published();
                f.at_primary(&["update", "--remote"]);
                let bare = f.l.w.manifest_bares[0].1.clone();
                pushed(&f.l, &bare, "theirs.txt", |_| "theirs\n".to_owned());
                f.at_primary(&["fetch"]);
                in_primary(f, &["update", "--remote"])
            },
            in_primary(
                diverged_upstream(without_a_seat()),
                &["update", "--remote", "--reset-to-upstream", APP]
            ),
        ],
        "update --continue" => each![{
            let f = diverged_upstream(Fixture::new());
            stopped(
                &f,
                &f.primary(),
                &["update", "--remote", "--merge-upstream"],
            );
            resolve(&f.l.app, "a.txt");
            in_primary(f, &["update", "--remote", "--continue"])
        }],
        "workweave" => each![in_primary(
            Fixture::new(),
            &["workweave", "--hook-mode", "create", "second"]
        )],
        "workweave create" => each![
            in_primary(Fixture::new(), &["workweave", "create", "second"]),
            in_seat(Fixture::new(), &["workweave", "create", "second"]),
        ],
        "workweave delete" => each![{
            let f = Fixture::new();
            seat_of(&f.l.w, "second");
            in_primary(f, &["workweave", "delete", "second"])
        }],
        "workweave list" => each![in_seat(Fixture::new(), &["workweave", "list"])],
        "workweave set-copy" => each![in_primary(
            Fixture::new(),
            &["workweave", "set-copy", ".env"]
        )],
        "workweave set-default-create-basedir" => each![in_primary(
            Fixture::new(),
            &["workweave", "set-default-create-basedir", "elsewhere"]
        )],
        "workweave set-disposable" => each![in_primary(
            Fixture::new(),
            &["workweave", "set-disposable", "notes"]
        )],
        "workweave set-link" => each![in_primary(
            Fixture::new(),
            &["workweave", "set-link", ".env"]
        )],
        // It writes only through the rwv it runs.
        "<plugin>" => Vec::new(),
        _ => panic!("no case is written for `rwv {spelling}`"),
    }
}

fn text_of(at: &Path) -> String {
    match std::fs::read_link(at) {
        Ok(to) => format!("-> {}", to.display()),
        Err(_) => String::from_utf8_lossy(&std::fs::read(at).unwrap_or_default()).into_owned(),
    }
}

fn store(repo: &str, dir: &Path, all: &mut World) {
    let format = "--format=%(refname) %(objectname)";
    for line in git(dir, &["for-each-ref", format]).lines() {
        let (name, at) = line.split_once(' ').unwrap();
        let own = ["refs/rwv/log/", "refs/jj/", "refs/heads/rwv-records"];
        if own.iter().any(|ns| name.starts_with(ns)) {
            continue;
        }
        let kind = match name.starts_with("refs/rwv/") {
            true => "kept",
            false => "ref",
        };
        all.insert(format!("{kind} {repo} {name}"), at.to_owned());
    }
    if git(dir, &["branch", "--list", "rwv-records"]).is_empty() {
        return;
    }
    for path in git(dir, &["ls-tree", "--name-only", "rwv-records"]).lines() {
        let text = git(dir, &["show", &format!("rwv-records:{path}")]);
        all.insert(format!("record {repo} {}", path.replace("%2F", "/")), text);
    }
}

fn checkout(l: &Landing, dir: &Path, all: &mut World) {
    let private = PathBuf::from(git(dir, &["rev-parse", "--absolute-git-dir"]));
    let shared = git(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    let shared = PathBuf::from(shared);
    let home = shared.parent().unwrap();
    let repo = home.strip_prefix(primary(l)).unwrap_or(home);
    let repo = repo.to_str().unwrap();
    let name = match private == shared {
        true => "default".to_owned(),
        false => private.file_name().unwrap().to_str().unwrap().to_owned(),
    };
    if private == shared {
        store(repo, dir, all);
        for line in git(dir, &["config", "--local", "--list"]).lines() {
            let (key, value) = line.split_once('=').unwrap_or((line, ""));
            all.insert(format!("config {repo} {key}"), value.to_owned());
        }
    }
    for entry in std::fs::read_dir(&private).unwrap() {
        let at = entry.unwrap().path();
        let file = at.file_name().unwrap().to_str().unwrap();
        if file.starts_with("rwv-") && !file.ends_with(".lock") {
            all.insert(format!("file {}", at.display()), text_of(&at));
        }
        if file == "locked" {
            all.insert(format!("worktree lock {repo} {name}"), text_of(&at));
        }
    }
    let branch = git(dir, &["rev-parse", "--symbolic-full-name", "HEAD"]);
    let branch = branch.strip_prefix("refs/heads/").unwrap_or("-");
    let at = git(dir, &["rev-parse", "HEAD"]);
    all.insert(format!("checkout {repo} {name}"), format!("{branch} {at}"));
    let status = cleared_env::command("git")
        .args(["status", "--porcelain", "--ignored", "-uall"])
        .current_dir(dir)
        .output()
        .unwrap();
    let status = String::from_utf8(status.stdout).unwrap();
    for line in status.lines() {
        let (state, path) = line.split_at(3);
        if path.starts_with(".jj/") {
            continue;
        }
        let at = dir.join(path);
        all.insert(
            format!("file {}", at.display()),
            format!("{state}{}", text_of(&at)),
        );
    }
}

fn walk(l: &Landing, dir: &Path, all: &mut World) {
    if dir.join(".git").exists() {
        return checkout(l, dir, all);
    }
    if dir.join("objects").is_dir() && dir.join("HEAD").is_file() {
        let name = dir.file_name().unwrap().to_str().unwrap();
        return store(&format!("remote {name}"), dir, all);
    }
    for entry in std::fs::read_dir(dir).unwrap() {
        let at = entry.unwrap().path();
        let name = at.file_name().unwrap().to_str().unwrap();
        if name == ".jj" || at.ends_with(".rwv/log") || name.starts_with("clone-of-") {
            continue;
        }
        match at.is_dir() && !at.is_symlink() {
            true => walk(l, &at, all),
            false => {
                all.insert(format!("file {}", at.display()), text_of(&at));
            }
        }
    }
}

fn world(f: &Fixture) -> World {
    let mut all = World::new();
    for root in f.roots() {
        walk(&f.l, &root, &mut all);
    }
    all
}

type Moves = BTreeMap<String, (Option<String>, Option<String>)>;

fn moved(before: &World, after: &World) -> Moves {
    let things = before.keys().chain(after.keys());
    let states = |thing: &String| (before.get(thing).cloned(), after.get(thing).cloned());
    let all = things.map(|thing| (thing.clone(), states(thing)));
    all.filter(|(_, (old, new))| old != new).collect()
}

fn short(state: &Option<String>) -> String {
    match state {
        None => "nothing".to_owned(),
        Some(text) => {
            let text = text.replace('\n', "|");
            match text.char_indices().nth(70) {
                Some((at, _)) => format!("{}...", &text[..at]),
                None => text,
            }
        }
    }
}

fn lines(moves: &Moves, l: &Landing) -> String {
    let root = root(l).display().to_string();
    let line = |(thing, (old, new)): (&String, &(Option<String>, Option<String>))| {
        format!("      {thing}: {} => {}\n", short(old), short(new)).replace(&root, "~")
    };
    moves.iter().map(line).collect()
}

fn changes_in(entries: &[Value]) -> usize {
    let rounds = entries.iter().flat_map(|e| e["rounds"].as_array().unwrap());
    rounds.map(|r| r["changes"].as_array().unwrap().len()).sum()
}

/// The entries `now` holds and `then` did not, and of one that goes on what it
/// has more.
fn since(then: &[Value], now: Vec<Value>) -> Vec<Value> {
    let mut own = Vec::new();
    for mut entry in now {
        let was = then.iter().find(|e| e["head"]["id"] == entry["head"]["id"]);
        let mut had = was.map_or(0, |was| changes_in(std::slice::from_ref(was)));
        if was == Some(&entry) {
            continue;
        }
        for round in entry["rounds"].as_array_mut().unwrap() {
            let changes = round["changes"].as_array_mut().unwrap();
            let known = had.min(changes.len());
            changes.drain(..known);
            had -= known;
        }
        own.push(entry);
    }
    own
}

/// What a changed thing is, or none where no undo is to bring it back: what rwv
/// keeps for itself while a verb runs or to be quicker, and a restore point
/// that is made, or that a verb's own end drops.
fn kind_of(thing: &str, new: &Option<String>) -> Option<&'static str> {
    let (kind, rest) = thing.split_once(' ').unwrap();
    let file = rest.rsplit('/').next().unwrap();
    Some(match kind {
        "ref" if rest.starts_with("remote ") || rest.contains(" refs/remotes/") => "remote",
        "record" if rest.starts_with("remote ") => "remote",
        "ref" => "branch",
        "record" => "record",
        "checkout" => "checkout",
        "config" => "config",
        "worktree" => "worktree lock",
        "kept" if new.is_some() => return None,
        "kept" if rest.contains("/rebased-") || rest.contains(" refs/rwv/pre-op/") => return None,
        "kept" => "restore point",
        "file" => match file {
            "rwv-workspace-state" => "workspace state",
            "rwv-workweave-index" => "workweave index",
            ".rwv-workweave" => "workweave marker",
            ".rwv-active" => "active project",
            "settings.json" => "settings of claude",
            "rwv-settled" | "rwv-jj-integration" | "rwv-jj-records" | "rwv-landings" => {
                return None
            }
            ".rwv-op" | ".rwv-op-lease" | ".rwv-op.running" => return None,
            _ if file.starts_with("rwv-replayed-") => return None,
            // An integration makes it again.
            ".rwv-owned-digests" => return None,
            _ if file.ends_with(".code-workspace") || rest.contains("/gita/") => return None,
            _ => "file",
        },
        other => panic!("no kind is named for {other}"),
    })
}

/// The kinds of `moves`; of a repository made, moved or removed, that alone.
fn kinds(moves: &Moves) -> BTreeSet<&'static str> {
    let whole = |(thing, (old, new)): (&String, &(Option<String>, Option<String>))| {
        let repo = thing.strip_prefix("checkout ")?.strip_suffix(" default")?;
        (old.is_none() || new.is_none()).then(|| repo.to_owned())
    };
    let repos: Vec<String> = moves.iter().filter_map(whole).collect();
    let is_of_one = |thing: &str| {
        let named = |repo: &String| {
            thing.contains(&format!(" {repo} ")) || thing.contains(&format!("{repo}/.git/"))
        };
        repos.iter().any(named)
    };
    let each = moves.iter().filter_map(|(thing, (_, new))| {
        let kind = kind_of(thing, new)?;
        Some(if is_of_one(thing) { "repository" } else { kind })
    });
    each.collect()
}

/// Whether the edit a checkout held went into the commit it moved to.
fn is_committed(thing: &str, old: &Option<String>, new: &Option<String>) -> bool {
    let (Some(path), Some(old), None) = (thing.strip_prefix("file "), old, new) else {
        return false;
    };
    let held = old.get(3..).unwrap_or_default();
    std::fs::read_to_string(path).is_ok_and(|now| now == held)
}

/// Whether what a checkout held is in one of `entries`, kept whole, and went.
fn is_held(entries: &[Value], (_, new): &(Option<String>, Option<String>)) -> bool {
    let rounds = entries.iter().flat_map(|e| e["rounds"].as_array().unwrap());
    let mut changes = rounds.flat_map(|r| r["changes"].as_array().unwrap());
    new.is_none() && changes.any(|c| c["kind"] == "working-copy")
}

fn is_as_said(thing: &str, said: &(Option<String>, Option<String>)) -> bool {
    match thing.strip_prefix("file ") {
        Some(path) => std::fs::read_to_string(path).ok() == said.1,
        None => false,
    }
}

/// The case's name: its verb, and each flag it is typed with.
fn name_of(spelling: &str, args: &[String]) -> String {
    let mut words: Vec<&str> = spelling.split_whitespace().collect();
    let flags = args.iter().map(String::as_str);
    for flag in flags.filter(|arg| arg.starts_with("--")) {
        if !words.contains(&flag) {
            words.push(flag);
        }
    }
    words.join(" ")
}

#[derive(Debug, PartialEq, Eq)]
enum Leaves {
    /// An entry that says what it changed.
    Entry,
    /// One that says it is not undone.
    NotUndone,
    Nothing,
}

struct Judged {
    /// The kinds of what it changed and its entry lacks, or leaves of it once
    /// undone.
    lacks: BTreeSet<&'static str>,
    leaves: Leaves,
    changed: bool,
    text: String,
}

/// `rwv undo` with no id does not go past `entry`, whose verb it does not
/// undo: it names that and the one of `earlier` it would come to.
fn assert_not_passed(case: &Case, at: &Path, entry: &Value, earlier: &[Value]) {
    let stood = world(&case.f);
    let out = case.f.l.rwv(&["undo"]).current_dir(at).output().unwrap();
    let said = describe(&out);
    assert_eq!(out.status.code(), Some(1), "{:?}: {said}", case.args);
    assert!(said.contains("rwv explain not-undone"), "{said}");
    let id = |e: &Value| e["head"]["id"].as_str().unwrap().to_owned();
    assert!(said.contains(&id(entry)), "{said}");
    let here = |e: &&Value| e["who"]["workspace"] == entry["who"]["workspace"];
    let taken_back: Vec<&Value> = earlier.iter().map(|e| &e["head"]["takes_back"]).collect();
    let mut before = earlier.iter().filter(here).filter(|e| {
        let is_taken_back = taken_back.contains(&&e["head"]["id"]);
        !is_not_undone(e) && e["head"]["takes_back"].is_null() && !is_taken_back
    });
    match before.next_back() {
        Some(before) => {
            let line = format!("rwv undo {}", id(before));
            assert!(said.contains(&line), "no `{line}`: {said}");
        }
        None => assert!(said.contains("No verb run here before that"), "{said}"),
    }
    let changed = moved(&stood, &world(&case.f));
    assert!(changed.is_empty(), "{:?}: {changed:#?}", case.args);
}

fn judged(case: &Case) -> Judged {
    let l = &case.f.l;
    let before = world(&case.f);
    let earlier = entries_of(l);
    let out = case.command().output().unwrap();
    assert!(out.status.success(), "{:?}: {}", case.args, describe(&out));
    let changed = moved(&before, &world(&case.f));
    let own = since(&earlier, entries_of(l));
    let mut text = String::new();
    let mut lacks = changed.clone();
    if !own.is_empty() {
        let says = said(&own);
        lacks.retain(|thing, states| match says.get(thing) {
            None => !is_committed(thing, &states.0, &states.1) && !is_held(&own, states),
            Some(said) => said != states && !is_as_said(thing, said),
        });
        let mut untrue = says;
        untrue.retain(|thing, said| !changed.contains_key(thing) && !is_as_said(thing, said));
        assert!(untrue.is_empty(), "{:?} says: {untrue:#?}", case.args);
    }
    let mut kinds_lacking = kinds(&lacks);
    text += &format!("   its entry lacks:\n{}", lines(&lacks, l));
    let leaves = match own.last() {
        Some(last) if is_not_undone(last) => Leaves::NotUndone,
        Some(_) => Leaves::Entry,
        None => Leaves::Nothing,
    };
    let at = match case.at.exists() {
        true => case.at.clone(),
        false => case.f.primary(),
    };
    if leaves == Leaves::NotUndone {
        assert_eq!(own.len(), 1, "{:?}: {own:#?}", case.args);
        assert_not_passed(case, &at, &own[0], &earlier);
    }
    // An abort is not undone.
    let undoes = leaves == Leaves::Entry;
    if let Some(entry) = own.last().filter(|e| undoes && e["verb"] != "abort") {
        let undo = ["undo", entry["head"]["id"].as_str().unwrap()];
        let out = l.rwv(&undo).current_dir(at).output().unwrap();
        assert!(out.status.success(), "{:?}: {}", case.args, describe(&out));
        let began = case.f.began.borrow().clone().unwrap_or(before);
        let left = moved(&began, &world(&case.f));
        kinds_lacking.extend(kinds(&left));
        text += &format!("   undone, it leaves:\n{}", lines(&left, l));
    }
    Judged {
        lacks: kinds_lacking,
        leaves,
        changed: !kinds(&changed).is_empty(),
        text,
    }
}

/// The verbs whose entry says that they are not undone, with what they change.
const NOT_UNDONE: &[(&str, &[&str])] = &[
    ("adopt", &["active project", "repository"]),
    ("adopt --continue", &["repository"]),
    (
        "branch create",
        &["branch", "checkout", "record", "workspace state"],
    ),
    ("branch delete", &["branch", "record"]),
    (
        "branch rename",
        &["branch", "checkout", "record", "workspace state"],
    ),
    ("branch set-history", &["branch", "checkout"]),
    (
        "branch set-mode",
        &["checkout", "record", "workspace state"],
    ),
    ("clone", &["repository"]),
    ("doctor --fix", &["workspace state", "workweave index"]),
    ("doctor --migrate", &["record"]),
    ("init --history", &["repository"]),
    ("integration set", &["branch", "checkout"]),
    ("integration set-enabled", &["branch", "checkout"]),
    ("integration swap", &["branch", "checkout"]),
    ("leave", &["config"]),
    ("member add", &["branch", "checkout", "repository"]),
    ("member move --continue", &["branch", "checkout"]),
    ("member move --to", &["branch", "checkout"]),
    ("member pin --commit", &["branch", "checkout"]),
    ("member place", &["branch", "checkout", "repository"]),
    ("member remove", &["branch", "checkout"]),
    (
        "member remove --delete",
        &["branch", "checkout", "repository"],
    ),
    ("member set-branch --new", &["branch", "checkout"]),
    ("member set-recurse-submodules", &["branch", "checkout"]),
    ("member set-role", &["branch", "checkout"]),
    ("member set-url", &["branch", "checkout"]),
    ("member split-branch", &["branch", "checkout"]),
    ("switch", &["checkout", "workspace state"]),
    ("update", &["checkout"]),
    (
        "workweave --hook-mode",
        &[
            "branch",
            "checkout",
            "record",
            "workspace state",
            "workweave index",
            "workweave marker",
        ],
    ),
    (
        "workweave create",
        &[
            "branch",
            "checkout",
            "record",
            "workspace state",
            "workweave index",
            "workweave marker",
        ],
    ),
    (
        "workweave delete",
        &[
            "branch",
            "checkout",
            "record",
            "workspace state",
            "workweave index",
            "workweave marker",
        ],
    ),
    ("workweave set-copy", &["branch", "checkout"]),
    ("workweave set-default-create-basedir", &["workweave index"]),
    ("workweave set-disposable", &["branch", "checkout"]),
    ("workweave set-link", &["branch", "checkout"]),
];

/// The verbs an undo goes past: they leave no entry, and take none away but
/// `leave --all`, which takes the log away.
const NO_ENTRY: &[(&str, &[&str])] = &[
    ("activate", &["active project"]),
    ("fetch", &["remote"]),
    ("leave --all", &["config"]),
    ("push", &["remote"]),
    ("restore-point drop", &["restore point"]),
    ("restore-point prune", &["restore point"]),
    ("restore-point restore", &["file"]),
    ("setup claude", &["settings of claude"]),
];

#[test]
fn every_verb_says_in_its_entry_all_it_changed_and_its_undo_brings_it_back() {
    let mut todo: Vec<_> = decided()
        .flat_map(|(spelling, _)| cases(spelling).into_iter().map(move |c| (spelling, c)))
        .collect();
    todo.reverse();
    let (todo, done) = (Mutex::new(todo), Mutex::new(Vec::new()));
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| loop {
                let Some((spelling, case)) = todo.lock().unwrap().pop() else {
                    return;
                };
                let run = std::panic::AssertUnwindSafe(|| {
                    let case = case();
                    (name_of(spelling, &case.args), judged(&case))
                });
                let run = std::panic::catch_unwind(run)
                    .map_err(|why| (spelling, why.downcast_ref::<String>().cloned()));
                done.lock().unwrap().push(run);
            });
        }
    });
    let mut wrong = Vec::new();
    let mut seen = BTreeSet::new();
    for run in done.into_inner().unwrap() {
        let (name, judged) = match run {
            Ok(run) => run,
            Err((spelling, why)) => {
                wrong.push(format!("`rwv {spelling}`: {}", why.unwrap_or_default()));
                continue;
            }
        };
        let listed = |list: &'static [(&'static str, &'static [&'static str])]| {
            list.iter().find(|(verb, _)| *verb == name)
        };
        let (known, wanted) = match (listed(NOT_UNDONE), listed(NO_ENTRY)) {
            (Some(known), _) => (Some(known), Leaves::NotUndone),
            (_, Some(known)) => (Some(known), Leaves::Nothing),
            _ if judged.changed => (None, Leaves::Entry),
            _ => (None, Leaves::Nothing),
        };
        seen.extend(known.map(|(verb, _)| *verb));
        let known: BTreeSet<&str> = known.into_iter().flat_map(|(_, k)| *k).copied().collect();
        let leaves = &judged.leaves;
        let is_open = !judged.changed && *leaves == Leaves::Entry;
        if judged.lacks != known || (*leaves != wanted && !is_open) {
            let (lacks, text) = (&judged.lacks, &judged.text);
            wrong.push(format!(
                "`rwv {name}` leaves {leaves:?}, not {wanted:?}, and that lacks {lacks:?}:\n{text}"
            ));
        }
    }
    let listed = NOT_UNDONE.iter().chain(NO_ENTRY);
    let unseen = listed.filter(|(verb, _)| !seen.contains(verb));
    wrong.extend(unseen.map(|(verb, _)| format!("`rwv {verb}` is listed, and no case runs it")));
    wrong.sort();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

fn undo(f: &Fixture, args: &[&str]) -> (Option<i32>, String) {
    let mut undo = f.l.rwv(&["undo"]);
    undo.args(args).current_dir(f.primary());
    let out = undo.output().unwrap();
    (out.status.code(), describe(&out))
}

/// One whose newest entry is of a lock in the primary.
fn locked(f: Fixture) -> Fixture {
    commit(&f.l.app, "more.txt", "more\n");
    f.at_primary(&["lock", "--commit"]);
    f
}

#[test]
fn an_undo_names_every_verb_it_does_not_go_past() {
    let f = locked(Fixture::new());
    f.at_primary(&["init", "tools", "--history", "linear"])
        .at_primary(&["activate", "proj"])
        .at_primary(&["init", "more", "--history", "linear"])
        .at_primary(&["activate", "proj"]);
    let entries = entries_of(&f.l);
    let id = |n: usize| entries[entries.len() - n]["head"]["id"].as_str().unwrap();
    assert_eq!(entries[entries.len() - 3]["verb"], "lock");

    for args in [&[][..], &["--dry-run"]] {
        let (code, said) = undo(&f, args);
        assert_eq!(code, Some(1), "{said}");
        for part in ["init more", "init tools", id(1), id(2)] {
            assert!(said.contains(part), "no {part}: {said}");
        }
        assert!(said.contains(&format!("\n  rwv undo {}", id(3))), "{said}");
    }
    let (code, said) = undo(&f, &[id(2)]);
    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("rwv explain not-undone"), "{said}");
    let (_, listed) = undo(&f, &["--list"]);
    let not_undone = entries.iter().filter(|e| is_not_undone(e)).count();
    let said = listed.matches("done; cannot be undone: ").count();
    assert_eq!(said, not_undone, "{listed}");

    let primary = f.primary().display().to_string();
    let first = entries.iter().find(|e| e["verb"] == "lock").unwrap();
    assert_eq!(first["who"]["workspace"], primary.as_str());
    let first = first["head"]["id"].as_str().unwrap();
    for (undone, before) in [(id(3), first), (first, "No verb run here before that")] {
        let (code, said) = undo(&f, &[undone]);
        assert_eq!(code, Some(0), "{said}");
        let (code, said) = undo(&f, &[]);
        assert_eq!(code, Some(1), "{said}");
        for part in ["init more", "init tools", "workweave create", before] {
            assert!(said.contains(part), "no {part}: {said}");
        }
    }
}

#[test]
fn what_blocks_an_undo_is_named_with_the_verbs_run_since_that_are_not_undone() {
    let f = locked(Fixture::new());
    let locked = entries_of(&f.l).pop().unwrap();
    let url = bare_named(&f.l, "lib");
    f.at_primary(&["member", "add", &url]);
    let (code, said) = undo(&f, &[locked["head"]["id"].as_str().unwrap()]);
    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("rwv explain undo-blocked"), "{said}");
    let (_, since) = said.split_once("may be of one of these").expect(&said);
    assert!(since.contains("rwv member add"), "{said}");
}

#[test]
fn a_verb_that_changed_nothing_or_was_aborted_is_not_in_the_way_of_an_undo() {
    let (f, from) = another_weave();
    let f = locked(f);
    let stood = entries_of(&f.l);
    for args in [
        &["member", "add", "no/such/scheme/at-all"][..],
        &["leave", "a/b/c"],
    ] {
        let out = f.l.rwv(args).current_dir(f.primary()).output().unwrap();
        assert!(!out.status.success(), "{args:?}");
    }
    assert_eq!(entries_of(&f.l), stood, "refused");

    killed(&f, &f.primary(), &["adopt", &from], "adopt-member-moved");
    assert_eq!(entries_of(&f.l).len(), stood.len() + 1);
    let other = f.others[0].workspace.clone();
    ok(&f.l.rwv(&["abort"]).current_dir(other).output().unwrap());
    assert_eq!(entries_of(&f.l), stood, "aborted");
    let (code, said) = undo(&f, &[]);
    assert_eq!(code, Some(0), "{said}");
}
