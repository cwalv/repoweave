//! What `rwv workweave delete` and `rwv land --retire` do with each thing that
//! can stand in a workweave, and what `judge` says of it beside: every state is
//! made in a workweave of its own, and the test tells both answers.

use crate::common;
use common::compared::file_in;
use common::pause::Paused;
use common::scenario_sandbox::{Machine, Remote, Repo, Sandbox, Seed};
use repoweave::symlink::LinkTarget;
use serde_json::Value;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const APP: &str = "local/remotes/app";
const LIB: &str = "local/remotes/lib";
const PROJECT: &str = "projects/proj";

struct Weave {
    sb: Sandbox,
    root: PathBuf,
    /// The folders tools are looked for in, where not those of the machine.
    path: Option<OsString>,
}

/// A workweave of its own for one state.
struct Seat<'a> {
    of: &'a Weave,
    name: &'static str,
    dir: PathBuf,
}

/// One removal: how it ended, what it said, and what `judge` says beside.
struct Told {
    exit: i32,
    said: String,
    compared: Option<Value>,
}

impl Weave {
    fn new() -> Self {
        Self::seeded(Seed::default())
    }

    fn seeded(seed: Seed) -> Self {
        let sb = Sandbox::new(seed.history("linear"));
        let root = sb.prepare_machine(Machine::A);
        let clone = sb.clone_command(Repo::Proj);
        let weave = Self {
            sb,
            root,
            path: None,
        };
        let clone: Vec<&str> = clone.iter().map(String::as_str).collect();
        weave.rwv(&weave.root, &clone);
        weave
    }

    fn command(&self, at: &Path, args: &[&str]) -> Command {
        let mut command = self.sb.rwv_command(at, args);
        command.envs(self.path.iter().map(|path| ("PATH", path)));
        command
    }

    fn rwv(&self, at: &Path, args: &[&str]) -> String {
        let out = self.command(at, args).output().unwrap();
        let said = said(&out);
        assert!(out.status.success(), "rwv {args:?}:\n{said}");
        said
    }

    fn git(&self, at: &Path, args: &[&str]) -> String {
        self.sb.git_ok(at, args)
    }

    /// The weave's own clone of `repo`.
    fn clone_of(&self, repo: &str) -> PathBuf {
        common::under(&self.root, repo)
    }

    fn remote_of(&self, repo: Repo) -> PathBuf {
        self.sb.remote_store(Remote::origin(repo))
    }

    fn has_branch(&self, repo: &str, seat: &Seat) -> bool {
        let named = format!("refs/heads/{}", seat.branch());
        let get = ["show-ref", "--verify", "-q", &named];
        self.sb.git(&self.clone_of(repo), &get).status.success()
    }

    fn commit_in(&self, at: &Path, file: &str, text: &str) -> String {
        write(at, file, text);
        self.git(at, &["add", file]);
        self.git(at, &["commit", "-qm", file]);
        self.git(at, &["rev-parse", "HEAD"])
    }

    /// How a line names the branch of `seat` in the weave's clone of `repo`.
    fn branch_in(&self, repo: &str, seat: &Seat) -> String {
        format!(
            "branch {} in {}",
            seat.branch(),
            self.clone_of(repo).display()
        )
    }

    fn cloned_elsewhere(&self, repo: Repo) -> PathBuf {
        let (from, at) = (self.remote_of(repo), self.sb.root.join("elsewhere"));
        let clone = ["clone", "-q", from.to_str().unwrap(), at.to_str().unwrap()];
        self.git(&self.sb.root, &clone);
        at
    }

    /// Somebody else's `branch` at the remote of `repo`.
    fn pushed_elsewhere(&self, repo: Repo, branch: &str) {
        let elsewhere = self.cloned_elsewhere(repo);
        self.git(&elsewhere, &["checkout", "-qb", branch]);
        self.commit_in(&elsewhere, "theirs", "theirs\n");
        self.git(&elsewhere, &["push", "-q", "origin", branch]);
    }

    /// A commit made in `clone` that its remote has.
    fn publish_from(&self, clone: &Path) {
        self.commit_in(clone, "published", "published\n");
        let push = ["push", "-q", "origin", "HEAD:refs/heads/published"];
        self.git(clone, &push);
    }

    /// An ignored file, a hook and a config value in `clone`.
    fn set_up(&self, clone: &Path) {
        append(clone, ".git/info/exclude", ".env\n");
        write(clone, ".env", "secret\n");
        let hook = common::under(clone, ".git/hooks/pre-commit");
        common::write_executable(&hook, "#!/bin/sh\n");
        self.git(clone, &["config", "my.key", "value"]);
    }

    fn seat(&self, name: &'static str) -> Seat<'_> {
        self.rwv(&self.root, &["workweave", "create", name]);
        let dir = self.sb.workweave_container(Machine::A);
        let dir = dir.join(format!("proj--{name}"));
        Seat {
            of: self,
            name,
            dir,
        }
    }

    fn told(&self, mut run: Command) -> Told {
        let file = file_in(&self.sb.root);
        let lines = || std::fs::read_to_string(&file).unwrap_or_default();
        let before = lines().lines().count();
        let out = run.output().unwrap();
        let compared = lines()
            .lines()
            .skip(before)
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|event| event["event"] == "compared")
            .last();
        Told {
            exit: out.status.code().unwrap(),
            said: said(&out),
            compared,
        }
    }
}

impl Seat<'_> {
    fn at(&self, repo: &str) -> PathBuf {
        common::under(&self.dir, repo)
    }

    fn branch(&self) -> String {
        format!("proj--{}", self.name)
    }

    fn delete(&self, words: &[&str]) -> Told {
        let args = [&["workweave", "delete", self.name][..], words].concat();
        self.of.told(self.of.command(&self.of.root, &args))
    }

    fn retire(&self) -> Told {
        let args = ["land", "--retire"];
        self.of.told(self.of.command(&self.dir, &args))
    }

    /// A clone of `from` where the checkout of `repo` stood.
    fn clone_instead(&self, repo: &str, from: &Path) -> PathBuf {
        let at = self.at(repo);
        std::fs::remove_dir_all(&at).unwrap();
        self.clone_to(from, repo)
    }

    fn clone_to(&self, from: &Path, to: &str) -> PathBuf {
        let at = self.at(to);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        let (from, to) = (from.to_str().unwrap(), at.to_str().unwrap());
        self.of.git(&self.dir, &["clone", "-q", from, to]);
        at
    }
}

impl Told {
    /// How the run ended, whether it printed each of `says`, and every way in
    /// which `judge` differs.
    #[track_caller]
    fn is(&self, exit: i32, says: &[&str], differs: &[&str]) -> &Self {
        assert_eq!(self.exit, exit, "{}", self.said);
        for says in says {
            assert!(self.said.contains(says), "{says:?} in:\n{}", self.said);
        }
        let compared = self.compared.as_ref().expect("it was compared");
        let found = compared["differences"].as_array().unwrap().iter();
        let mut found: Vec<String> = found
            .map(|d| {
                format!(
                    "{}: {}",
                    d["of"].as_str().unwrap(),
                    d["what"].as_str().unwrap()
                )
            })
            .collect();
        found.sort();
        found.dedup();
        assert_eq!(found, differs, "{}\n{}", self.said, self.judged());
        self
    }

    /// Every line of which `judge` says something.
    fn judged(&self) -> String {
        let compared = self.compared.as_ref().expect("it was compared");
        let mut said = String::new();
        for line in compared["says"].as_array().unwrap() {
            let told = |part: &str| line[part].as_array().unwrap().clone();
            let parts = ["holds", "keeps", "names", "unread"];
            if parts.iter().any(|part| !told(part).is_empty()) {
                said += &format!("{}", line["thing"]);
                for part in parts.iter().filter(|part| !told(part).is_empty()) {
                    said += &format!("\n  {part} {:?}", line[part]);
                }
                said += "\n";
            }
        }
        said
    }

    /// `judge` tells `what` in `part` of the first thing with `thing` in its
    /// name: "holds", "keeps" or "names".
    #[track_caller]
    fn judge(&self, thing: &str, part: &str, what: &str) -> &Self {
        let compared = self.compared.as_ref().expect("it was compared");
        let mut said = compared["says"].as_array().unwrap().iter();
        let line = said.find(|line| line["thing"].as_str().unwrap().contains(thing));
        let line = line.unwrap_or_else(|| panic!("no line for {thing}: {}", self.judged()));
        let told = line[part].as_array().unwrap();
        let found = told.iter().any(|told| told == what);
        assert!(found, "{part} {what:?}:\n{}", self.judged());
        self
    }
}

fn said(out: &Output) -> String {
    [&out.stdout, &out.stderr]
        .map(|text| String::from_utf8_lossy(text).into_owned())
        .concat()
}

fn write(at: &Path, file: &str, text: &str) {
    let file = common::under(at, file);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

fn append(at: &Path, file: &str, text: &str) {
    let file = common::under(at, file);
    let had = std::fs::read_to_string(&file).unwrap();
    std::fs::write(file, had + text).unwrap();
}

fn link(to: &Path, at: &Path, kind: LinkTarget) {
    repoweave::symlink::create(to, at, kind).unwrap();
}

const GOES: &[&str] = &["dropped the record of"];

#[test]
fn an_edit_is_asked_about_and_kept_by_the_word_and_a_hidden_one_goes_unasked() {
    let weave = Weave::new();
    let seat = weave.seat("edits");
    let app = seat.at(APP);
    append(&app, "README", "changed\n");
    write(&app, "untracked", "mine\n");
    write(&app, "staged", "staged\n");
    weave.git(&app, &["add", "staged"]);
    append(&app, "staged", "and changed again\n");
    append(&seat.at(PROJECT), "rwv.toml", "# mine\n");
    seat.delete(&[])
        .is(1, &["edits dirty", "untracked", "rwv.toml"], &[])
        .judge(APP, "holds", "edits")
        .judge(PROJECT, "holds", "edits");
    seat.delete(&["--discard-uncommitted"])
        .is(0, GOES, &[])
        .judge(APP, "keeps", "edits")
        .judge(PROJECT, "keeps", "edits");
    assert!(weave
        .rwv(&weave.root, &["restore-point", "list"])
        .contains(APP));

    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let seat = weave.seat(if flag.contains("skip") {
            "skip"
        } else {
            "assume"
        });
        weave.git(&seat.at(APP), &["update-index", flag, "README"]);
        append(&seat.at(APP), "README", "hidden\n");
        seat.delete(&[])
            .is(0, GOES, &["a checkout: asks now: hidden edits"]);
    }
}

#[test]
fn ignored_files_go_and_a_sparse_checkouts_missing_ones_are_no_change() {
    let weave = Weave::new();
    append(&weave.clone_of(APP), ".git/info/exclude", ".env\n");
    let seat = weave.seat("ignored");
    write(&seat.at(APP), ".env", "secret\n");
    seat.delete(&[])
        .is(0, GOES, &["a checkout: names now: ignored files"])
        .judge(APP, "names", "ignored files");
    weave.commit_in(&weave.clone_of(LIB), "deep/file", "deep\n");
    weave.rwv(&weave.root, &["lock", "--commit"]);
    let seat = weave.seat("sparse");
    weave.git(&seat.at(LIB), &["sparse-checkout", "set", "nothing"]);
    assert!(!seat.at(LIB).join("deep").exists());
    seat.delete(&[]).is(0, GOES, &[]);
}

#[test]
fn a_checkout_whose_link_to_its_clone_is_gone_is_refused_but_for_a_member_the_seat_alone_lists() {
    let weave = Weave::new();
    let seat = weave.seat("listed");
    write(&seat.at(APP), "notes", "mine\n");
    std::fs::remove_file(seat.at(APP).join(".git")).unwrap();
    seat.delete(&[])
        .is(1, &["is not a vcs repository"], &[])
        .judge(APP, "holds", "no repository");
    std::fs::write(seat.at(APP).join(".git"), "").unwrap();
    seat.delete(&[]).is(1, &["records do not read"], &[]);

    let seat = weave.seat("project");
    std::fs::remove_file(seat.at(PROJECT).join(".git")).unwrap();
    let told = seat.delete(&[]);
    assert_eq!(told.exit, 1);
    assert!(
        told.said.contains("is not a linked checkout"),
        "{}",
        told.said
    );
    assert!(told.compared.is_none());

    let seat = weave.seat("own");
    let url = weave.sb.root.join("added.git");
    let from = weave.remote_of(Repo::App);
    let clone = ["clone", "-q", "--bare", from.to_str().unwrap(), "added.git"];
    weave.git(&weave.sb.root, &clone);
    weave.rwv(&seat.dir, &["member", "add", &common::file_url(&url)]);
    let added = std::fs::read_dir(seat.at("local")).unwrap();
    let added: Vec<PathBuf> = added.flatten().map(|e| e.path().join("added")).collect();
    let added = added.iter().find(|at| at.is_dir()).unwrap();
    weave.commit_in(added, "notes", "mine\n");
    std::fs::remove_file(added.join(".git")).unwrap();
    seat.delete(&[])
        .is(3, &["unlanded"], &["a checkout: asks now: no repository"]);
    assert!(!seat.dir.exists());
}

const ON_ITS_WAY: &str = "a record: writes no more: a refused removal is on its way";
const REFUSED_AFTER_THE_LANDING: &str = "the landing is done and the workweave was not deleted";

#[test]
fn a_locked_checkout_is_met_half_way_and_what_is_left_is_judged_as_it_stands() {
    let weave = Weave::new();
    let seat = weave.seat("locked");
    let lib = seat.at(LIB);
    let lock = ["worktree", "lock", "--reason", "leave this"];
    weave.git(&lib, &[&lock[..], &[lib.to_str().unwrap()]].concat());
    seat.delete(&[])
        .is(
            1,
            &["git worktree lock"],
            &["a checkout: asks beforehand: locked", ON_ITS_WAY],
        )
        .judge(LIB, "holds", "locked");
    assert!(!seat.at(APP).exists() && lib.exists());

    append(&lib, "README", "since\n");
    weave.git(&lib, &["worktree", "unlock", lib.to_str().unwrap()]);
    seat.delete(&[])
        .is(1, &["edits dirty", "README"], &[])
        .judge(LIB, "holds", "edits");
    seat.delete(&["--discard-uncommitted"])
        .is(0, &["kept as restore point"], &[])
        .judge(LIB, "keeps", "edits");

    let seat = weave.seat("landed");
    let lib = seat.at(LIB);
    weave.git(&lib, &["worktree", "lock", lib.to_str().unwrap()]);
    seat.retire()
        .is(
            1,
            &["git worktree lock", REFUSED_AFTER_THE_LANDING],
            &["a checkout: asks beforehand: locked", ON_ITS_WAY],
        )
        .judge(LIB, "holds", "locked");
}

#[test]
fn a_delete_killed_half_way_asks_about_what_came_since() {
    let weave = Weave::new();
    append(&weave.clone_of(APP), ".git/info/exclude", "vendor/\n");
    let cut = |name| {
        let seat = weave.seat(name);
        let from = weave.remote_of(Repo::Lib);
        let nest = seat.clone_to(&from, "local/remotes/app/vendor/lib");
        let command = weave.command(&weave.root, &["workweave", "delete", name]);
        let pause = weave.sb.root.join(format!("pause-{name}"));
        let held = Paused::spawn(command, "remove-marked", &pause);
        held.unwrap().kill();
        (seat, nest)
    };
    let (seat, _) = cut("edited");
    write(&seat.at(APP), "since", "since\n");
    seat.delete(&[])
        .is(1, &["edits dirty", "since"], &[])
        .judge(APP, "holds", "edits");

    let (seat, nest) = cut("broken");
    weave.commit_in(&nest, "since", "since\n");
    std::fs::remove_file(nest.join(".git/HEAD")).unwrap();
    seat.delete(&[]).is(1, &["what could not be read"], &[]);
}

#[test]
fn a_missing_folder_is_refused_and_a_missing_workweave_goes_with_what_only_its_records_hold() {
    let weave = Weave::new();
    let seat = weave.seat("member");
    std::fs::rename(seat.at(APP), weave.sb.root.join("away")).unwrap();
    seat.delete(&[]).is(1, &["its folder is gone"], &[]).judge(
        APP,
        "holds",
        "its folder is missing",
    );

    let gone = |name| {
        let seat = weave.seat(name);
        let app = seat.at(APP);
        weave.git(&app, &["checkout", "-q", "--detach"]);
        weave.commit_in(&app, "alone", "alone\n");
        write(&app, "staged", "staged\n");
        weave.git(&app, &["add", "staged"]);
        seat
    };
    let seat = gone("whole");
    std::fs::rename(&seat.dir, weave.sb.root.join("whole")).unwrap();
    seat.delete(&[]).is(
        0,
        GOES,
        &[
            "a checkout: keeps now: what its record holds",
            "a checkout: names now: the record of a missing folder",
        ],
    );

    let seat = gone("locked");
    let app = seat.at(APP);
    weave.git(&app, &["worktree", "lock", app.to_str().unwrap()]);
    std::fs::rename(&seat.dir, weave.sb.root.join("locked")).unwrap();
    seat.delete(&[]).is(
        0,
        GOES,
        &[
            "a checkout: asks now: locked",
            "a checkout: names now: the record of a missing folder",
        ],
    );
}

#[test]
fn a_link_in_a_checkouts_place_goes_and_what_it_leads_to_does_not() {
    let weave = Weave::new();
    for name in ["clean", "staged"] {
        let seat = weave.seat(name);
        let app = seat.at(APP);
        if name == "staged" {
            write(&app, "staged", "staged\n");
            weave.git(&app, &["add", "staged"]);
        }
        let away = weave.sb.root.join(name);
        std::fs::rename(&app, &away).unwrap();
        link(&away, &app, LinkTarget::Directory);
        let told = seat.delete(&[]);
        told.is(
            1,
            &["a link stands"],
            &["a checkout: asks no more: behind a link"],
        );
        match name {
            "clean" => told.judge(APP, "names", "a link"),
            _ => told.judge(APP, "holds", "its folder is missing"),
        };
        assert!(away.join("README").exists());
    }
}

#[test]
fn a_commit_on_no_branch_is_asked_about_where_nothing_else_has_it() {
    let weave = Weave::new();
    weave.pushed_elsewhere(Repo::Lib, "other");
    weave.git(&weave.clone_of(LIB), &["fetch", "-q"]);
    let seat = weave.seat("theirs");
    let theirs = ["checkout", "-q", "--detach", "origin/other"];
    weave.git(&seat.at(LIB), &theirs);
    let away = weave.sb.unreachable(Remote::origin(Repo::Lib));
    seat.delete(&[]).is(0, GOES, &[]);
    drop(away);

    let seat = weave.seat("mine");
    weave.git(&seat.at(LIB), &["checkout", "-q", "--detach"]);
    weave.commit_in(&seat.at(LIB), "alone", "alone\n");
    seat.delete(&[])
        .is(1, &["detached with unpushed commits"], &[])
        .judge(LIB, "holds", "commits");
    seat.delete(&["--discard-unlanded"])
        .is(0, &["discarded detached commits"], &[])
        .judge(LIB, "keeps", "commits");

    for (name, held) in [
        ("bisect", "refs/bisect/bad"),
        ("tool", "refs/worktree/keep"),
    ] {
        let seat = weave.seat(name);
        let app = seat.at(APP);
        let commit = ["commit-tree", "-p", "HEAD", "-m", "alone", "HEAD^{tree}"];
        let commit = weave.git(&app, &commit);
        weave.git(&app, &["update-ref", held, &commit]);
        seat.delete(&[])
            .is(0, GOES, &["a checkout: keeps now: refs of its own"]);
    }

    let seat = weave.seat("undone");
    weave.commit_in(&seat.at(APP), "undone", "undone\n");
    weave.git(&seat.at(APP), &["reset", "-q", "--hard", "HEAD~1"]);
    seat.delete(&[]).is(0, GOES, &[]);
}

#[test]
fn a_clone_in_a_checkouts_place_is_asked_about_only_where_somebody_worked_in_it() {
    let weave = Weave::new();
    let from = weave.remote_of(Repo::App);
    let every_word = [
        "--discard-uncommitted",
        "--discard-unlanded",
        "--discard-unpublished",
        "--discard-unrecognized",
    ];
    let seat = weave.seat("work");
    let clone = seat.clone_instead(APP, &from);
    weave.commit_in(&clone, "mine", "mine\n");
    for words in [&[][..], &every_word] {
        seat.delete(words)
            .is(1, &["holding commits no remote has"], &[])
            .judge(APP, "holds", "a clone in its place");
    }

    let seat = weave.seat("stands");
    let clone = seat.clone_instead(APP, &from);
    let linked = weave.sb.root.join("linked");
    let add = ["worktree", "add", "-q", "--detach"];
    weave.git(&clone, &[&add[..], &[linked.to_str().unwrap()]].concat());
    seat.delete(&[])
        .is(1, &["would orphan"], &[])
        .judge(APP, "holds", "a clone in its place");

    let seat = weave.seat("published");
    let clone = seat.clone_instead(APP, &from);
    weave.publish_from(&clone);
    weave.set_up(&clone);
    seat.delete(&[]).is(
        0,
        GOES,
        &[
            "a checkout: names now: ignored files",
            "a checkout: names now: what is set up in a clone",
        ],
    );

    let from_now_on = |clone: &Path, at: &str| {
        weave.git(clone, &["remote", "set-url", "origin", at]);
    };
    let seat = weave.seat("fetched");
    from_now_on(&seat.clone_instead(APP, &from), "ssh://127.0.0.1:1/x");
    seat.delete(&[]).is(0, GOES, &[]);

    let seat = weave.seat("folder");
    let gone = weave.sb.root.join("gone.git");
    from_now_on(&seat.clone_instead(APP, &from), gone.to_str().unwrap());
    seat.delete(&[])
        .is(1, &["no repository stands now"], &[])
        .judge(APP, "holds", "a clone in its place");
}

#[test]
fn a_checkout_of_another_clone_goes_named_with_it_and_no_word_covers_what_is_in_it() {
    let weave = Weave::new();
    let other = weave.cloned_elsewhere(Repo::App);
    append(&other, ".git/info/exclude", ".env\n");
    let instead = |name| {
        let seat = weave.seat(name);
        let app = seat.at(APP);
        let app = app.to_str().unwrap();
        weave.git(&weave.clone_of(APP), &["worktree", "remove", app]);
        weave.git(
            &other,
            &["worktree", "add", "-q", "-b", &seat.branch(), app],
        );
        seat
    };
    const NAMES_IT: &str = "a checkout: names now: the other clone";
    let seat = instead("ignored");
    write(&seat.at(APP), ".env", "secret\n");
    seat.delete(&[])
        .is(0, GOES, &["a checkout: names now: ignored files", NAMES_IT]);

    let seat = instead("retired");
    write(&seat.at(APP), ".env", "secret\n");
    seat.retire().is(
        0,
        &["retired workweave"],
        &["a checkout: names now: ignored files", NAMES_IT],
    );

    let seat = instead("edited");
    append(&seat.at(APP), "README", "mine\n");
    seat.delete(&[]).is(1, &["edits dirty"], &[NAMES_IT]);
    seat.delete(&["--discard-uncommitted"]).is(
        0,
        GOES,
        &["a checkout: asks now: edits, of another clone", NAMES_IT],
    );

    let seat = instead("alone");
    weave.git(&seat.at(APP), &["checkout", "-q", "--detach"]);
    weave.commit_in(&seat.at(APP), "alone", "alone\n");
    seat.delete(&[])
        .is(1, &["detached with unpushed commits"], &[NAMES_IT]);
    seat.delete(&["--discard-unlanded"]).is(
        0,
        &["discarded detached commits"],
        &["a checkout: asks now: commits, of another clone", NAMES_IT],
    );
}

#[test]
fn a_checkout_off_the_list_goes_with_its_ignored_files_and_its_branch_is_named() {
    let weave = Weave::new();
    append(&weave.clone_of(LIB), ".git/info/exclude", ".env\n");
    let seats = ["landed", "mine"].map(|name| weave.seat(name));
    seats
        .iter()
        .for_each(|seat| append(&seat.at(LIB), "README", "mine\n"));
    weave.rwv(&weave.root, &["member", "remove", LIB]);
    for seat in &seats {
        let sync = weave.sb.rwv(&seat.dir, &["sync"]);
        assert!(seat.at(LIB).exists(), "{}", said(&sync));
        weave.git(&seat.at(LIB), &["checkout", "-q", "--", "README"]);
        write(&seat.at(LIB), ".env", "secret\n");
    }
    let [landed, mine] = &seats;
    landed.delete(&[]).is(
        0,
        GOES,
        &[
            "a branch: takes now",
            "a checkout: names now: ignored files",
        ],
    );
    weave.commit_in(&mine.at(LIB), "mine", "mine\n");
    mine.delete(&[]).is(
        0,
        GOES,
        &[
            "a branch: leaves now: a member's stays",
            "a branch: names now: left, not landed",
            "a checkout: names now: ignored files",
            "a record: leaves now: its branch stays",
        ],
    );
    for seat in &seats {
        assert!(weave.has_branch(LIB, seat));
    }
}

#[test]
fn a_branch_stays_over_a_pin_and_goes_where_it_has_landed_here_though_its_remote_is_silent() {
    let weave = Weave::new();
    let seat = weave.seat("pinned");
    weave.commit_in(&seat.at(APP), "two", "two\n");
    weave.rwv(&seat.dir, &["lock", "--commit"]);
    weave.git(&seat.at(PROJECT), &["branch", "release"]);
    let declared = ["branch", "set-mode", "release", "declared"];
    weave.rwv(&seat.dir, &declared);
    seat.delete(&["--discard-unlanded"])
        .is(3, &["is pinned by proj release"], &[])
        .judge(&weave.branch_in(APP, &seat), "holds", "pinned");

    let seat = weave.seat("silent");
    weave.commit_in(&seat.at(APP), "silent", "silent\n");
    weave.git(&seat.at(APP), &["push", "-q", "origin", &seat.branch()]);
    weave.rwv(&seat.dir, &["land"]);
    let away = weave.sb.unreachable(Remote::origin(Repo::App));
    seat.delete(&[]).is(
        3,
        &["unconfirmed"],
        &[
            "a branch: leaves no more: a member's stays, for none does",
            "a branch: leaves no more: a remote didn't answer",
            "a record: takes now, for no branch stays",
        ],
    );
    drop(away);
}

#[test]
fn a_colleagues_branch_the_server_dropped_goes_from_the_clone_by_todays_prune_alone() {
    let weave = Weave::new();
    weave.pushed_elsewhere(Repo::App, "colleague");
    weave.git(&weave.clone_of(APP), &["fetch", "-q"]);
    let seat = weave.seat("pruned");
    weave.git(&seat.at(APP), &["push", "-q", "origin", &seat.branch()]);
    let server = weave.remote_of(Repo::App);
    weave.git(&server, &["branch", "-D", "colleague"]);
    seat.delete(&[]).is(
        0,
        GOES,
        &["a copy of a remote's branch: goes without a line"],
    );
}

#[test]
fn a_projects_branch_stays_with_a_members_and_what_else_is_in_the_clones_is_not_touched() {
    let weave = Weave::new();
    let seat = weave.seat("mine");
    weave.commit_in(&seat.at(APP), "mine", "mine\n");
    let project = weave.branch_in(PROJECT, &seat);
    seat.delete(&[])
        .is(3, &["a member branch that belongs to it survives"], &[])
        .judge(&project, "holds", "a member's stays")
        .judge(&weave.branch_in(APP, &seat), "holds", "not landed")
        .judge("the record of branch", "holds", "its branch stays");
    assert!(weave.has_branch(PROJECT, &seat));

    let seat = weave.seat("beside");
    let app = seat.at(APP);
    weave.git(&app, &["branch", "own"]);
    append(&app, "README", "set aside\n");
    weave.git(&app, &["stash", "-q"]);
    seat.delete(&[]).is(0, GOES, &[]);
    let clone = weave.clone_of(APP);
    assert_ne!(weave.git(&clone, &["stash", "list"]), "");
    weave.git(&clone, &["rev-parse", "--verify", "own"]);
}

#[test]
fn a_repository_inside_goes_with_its_own_things_named_and_an_unreadable_one_is_asked_about() {
    let weave = Weave::new();
    append(&weave.clone_of(APP), ".git/info/exclude", "vendor/\n");
    let from = weave.remote_of(Repo::Lib);
    let inside = |seat: &Seat| seat.clone_to(&from, "local/remotes/app/vendor/lib");
    let seat = weave.seat("published");
    let nest = inside(&seat);
    weave.publish_from(&nest);
    weave.set_up(&nest);
    seat.delete(&[]).is(
        0,
        GOES,
        &[
            "a checkout: names now: a repository inside",
            "a checkout: names now: ignored files",
            "a checkout: names now: what is set up in a clone",
        ],
    );

    let seat = weave.seat("broken");
    let nest = inside(&seat);
    weave.commit_in(&nest, "mine", "mine\n");
    std::fs::remove_file(nest.join(".git/HEAD")).unwrap();
    seat.delete(&[]).is(1, &["what could not be read"], &[]);

    let seat = weave.seat("retired");
    weave.commit_in(&inside(&seat), "mine", "mine\n");
    seat.retire()
        .is(1, &[REFUSED_AFTER_THE_LANDING, "clone vendor/lib"], &[])
        .judge(APP, "holds", "a repository inside");
}

#[test]
fn what_nothing_declares_at_the_root_beside_a_checkout_or_a_project_is_asked_about() {
    let weave = Weave::new();
    let seat = weave.seat("mine");
    let places = ["notes", "local/remotes/beside", "projects/beside"];
    places.iter().for_each(|at| write(&seat.dir, at, "mine\n"));
    let told = seat.delete(&[]);
    told.is(1, &places, &[]);
    for at in places {
        told.judge(&format!("{at} at "), "holds", "an undeclared entry");
    }
    seat.delete(&["--discard-unrecognized"]).is(
        0,
        &[&["with no backup"][..], &places].concat(),
        &[],
    );

    let seat = weave.seat("retired");
    write(&seat.dir, "notes", "mine\n");
    seat.retire()
        .is(1, &[REFUSED_AFTER_THE_LANDING, "notes"], &[])
        .judge("notes at ", "holds", "an undeclared entry");
}

#[test]
fn what_is_declared_at_the_root_goes_and_a_copy_only_as_it_was_made() {
    let weave = Weave::new();
    for file in ["linked", "older", "changed"] {
        write(&weave.root, file, "as made\n");
    }
    for set in [
        &["set-link", "linked"][..],
        &["set-copy", "older", "changed"],
        &["set-disposable", "scratch"],
    ] {
        weave.rwv(&weave.root, &[&["workweave"], set].concat());
    }
    let seat = weave.seat("led");
    let mine = weave.sb.root.join("mine");
    write(&weave.sb.root, "mine", "mine\n");
    std::fs::remove_file(seat.at("linked")).unwrap();
    link(&mine, &seat.at("linked"), LinkTarget::File);
    write(&seat.dir, "scratch/log", "log\n");
    write(&seat.dir, ".DS_Store", "");
    seat.delete(&[]).is(
        0,
        GOES,
        &[
            "an entry: names now: a declared entry",
            "an entry: names now: a link",
        ],
    );
    assert!(mine.exists());

    let seat = weave.seat("copies");
    write(&weave.root, "older", "changed since\n");
    write(&seat.dir, "changed", "changed here\n");
    seat.delete(&[])
        .is(1, &["changed, older"], &[])
        .judge("older at ", "holds", "an undeclared entry")
        .judge("changed at ", "holds", "an undeclared entry");

    let with_a_clone_at = |name, at| {
        let seat = weave.seat(name);
        let clone = seat.clone_to(&weave.remote_of(Repo::Lib), at);
        weave.commit_in(&clone, "mine", "mine\n");
        seat
    };
    let seat = with_a_clone_at("deep", "scratch/as/deep");
    seat.delete(&[])
        .is(1, &["scratch/as/deep", "commits no remote has"], &[])
        .judge("scratch at ", "holds", "a repository inside");
    let seat = with_a_clone_at("flat", "scratch/lib");
    seat.delete(&[])
        .is(0, GOES, &["an entry: asks now: a repository inside"]);
}

#[test]
fn a_clone_no_list_names_is_an_undeclared_entry_and_the_word_for_one_covers_what_is_in_it() {
    let weave = Weave::new();
    let from = weave.remote_of(Repo::Lib);
    let seat = weave.seat("aside");
    seat.clone_to(&from, "local/remotes/.lib.rwv-replaced");
    seat.delete(&[]).is(1, &[".lib.rwv-replaced"], &[]).judge(
        ".lib.rwv-replaced at ",
        "holds",
        "an undeclared entry",
    );

    let seat = weave.seat("beside");
    seat.clone_to(&from, "local/remotes/extra");
    seat.delete(&[]).is(
        0,
        GOES,
        &["an entry: asks now: an undeclared entry, which is a clone"],
    );

    const NAMES_IT: &str = "an entry: names now: a repository inside";
    let seat = weave.seat("tools");
    let clone = seat.clone_to(&from, "tools/x");
    append(&clone, "README", "mine\n");
    weave.git(&clone, &["stash", "-q"]);
    let told = seat.delete(&[]);
    told.is(1, &["tools"], &[NAMES_IT]);
    assert!(!told.said.contains("tools/x"), "{}", told.said);
    seat.delete(&["--discard-unrecognized"])
        .is(0, &["with no backup: tools"], &[NAMES_IT]);

    let seat = weave.seat("retired");
    let clone = seat.clone_to(&from, "tools/x");
    weave.commit_in(&clone, "mine", "mine\n");
    seat.retire()
        .is(1, &[REFUSED_AFTER_THE_LANDING, "tools"], &[NAMES_IT])
        .judge("tools at ", "holds", "a repository inside");
}

#[cfg(unix)]
#[test]
fn a_folder_closed_to_its_owner_goes_and_one_of_another_user_or_a_root_is_refused_by_its_path() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |at: &Path, mode| {
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let weave = Weave::new();
    append(&weave.clone_of(APP), ".git/info/exclude", "cache/\n");
    let closed = |name, to| {
        let seat = weave.seat(name);
        let cache = seat.at(APP).join("cache");
        write(&cache, "file", "cached\n");
        mode(&cache, to);
        (seat, cache)
    };
    let (seat, _) = closed("readonly", 0o555);
    seat.delete(&[])
        .is(0, GOES, &["a checkout: names now: ignored files"]);
    let (seat, _) = closed("shut", 0o000);
    seat.delete(&[])
        .is(0, GOES, &["a checkout: unread: closed to its owner"]);
    let (_seat, cache) = closed("others", 0o000);
    let mut delete = weave.command(&weave.root, &["workweave", "delete", "others"]);
    let not_me = nix::unistd::geteuid().as_raw() + 1;
    delete.env("RWV_TEST_EUID", not_me.to_string());
    weave
        .told(delete)
        .is(1, &["belong to another user", "cache"], &[]);
    mode(&cache, 0o755);

    let seat = weave.seat("root");
    for at in [seat.dir.clone(), seat.at("local/remotes")] {
        mode(&at, 0o311);
        let told = seat.delete(&[]);
        mode(&at, 0o755);
        let compared = told.compared.unwrap();
        assert_eq!((told.exit, &compared["refused"]), (1, &Value::Bool(true)));
        for says in [&told.said, compared["unplanned"].as_str().unwrap()] {
            let names_it = format!("failed to list {}", at.display());
            assert!(says.contains(&names_it), "{says}");
        }
    }
    write(&seat.dir, "data/file", "mine\n");
    mode(&seat.at("data"), 0o000);
    let told = seat.delete(&[]);
    mode(&seat.at("data"), 0o755);
    told.is(1, &["disposable: data."], &[])
        .judge("data at ", "holds", "an undeclared entry");
}

#[test]
fn a_child_gets_the_parent_of_its_parent_and_two_folders_of_one_name_are_refused() {
    let weave = Weave::new();
    let seat = weave.seat("above");
    weave.rwv(&seat.dir, &["workweave", "create", "kid"]);
    seat.delete(&[]).is(
        1,
        &["target dependents"],
        &["a branch: no longer stops everything: lands into it"],
    );
    assert!(seat.dir.join(".rwv-deleting").exists());
    let onto_main = ["feature", "--target", "main"];
    let set_mode = ["branch", "set-mode", "proj--kid"];
    weave.rwv(&weave.root, &[set_mode, onto_main].concat());
    seat.delete(&[]).is(0, GOES, &[]);
    let kid = seat.dir.with_file_name("proj--kid");
    let marker = std::fs::read_to_string(kid.join(".rwv-workweave")).unwrap();
    assert!(!marker.contains("proj--above"), "{marker}");

    let seat = weave.seat("twice");
    let copy = seat.dir.with_file_name("proj--copy");
    std::fs::create_dir(&copy).unwrap();
    let marker = |dir: &Path| dir.join(".rwv-workweave");
    std::fs::copy(marker(&seat.dir), marker(&copy)).unwrap();
    let told = seat.delete(&[]);
    assert_eq!(told.exit, 1);
    assert!(told.said.contains("2 directories claim"), "{}", told.said);
    assert!(told.compared.is_none());
}

#[test]
fn the_journal_of_a_refused_delete_lets_a_later_repair_finish_it() {
    let weave = Weave::new();
    let seat = weave.seat("kept");
    weave.rwv(&seat.dir, &["workweave", "create", "kid"]);
    assert_eq!(seat.delete(&[]).exit, 1);
    let onto_main = ["feature", "--target", "main"];
    let set_mode = ["branch", "set-mode", "proj--kid"];
    weave.rwv(&weave.root, &[set_mode, onto_main].concat());
    std::fs::rename(seat.at(PROJECT), weave.sb.root.join("away")).unwrap();
    weave.git(&weave.clone_of(PROJECT), &["worktree", "prune"]);
    let said = weave.rwv(&weave.root, &["doctor", "--fix"]);
    assert!(said.contains("finished deleting"), "{said}");
    assert!(!seat.dir.exists());
}

#[test]
fn an_operation_open_in_the_workweave_is_refused() {
    let weave = Weave::new();
    let seat = weave.seat("open");
    weave.commit_in(&seat.at(APP), "README", "here\n");
    weave.commit_in(&weave.clone_of(APP), "README", "there\n");
    weave.rwv(&weave.root, &["lock", "--commit"]);
    let sync = weave.sb.rwv(&seat.dir, &["sync"]);
    assert!(!sync.status.success(), "{}", said(&sync));
    seat.delete(&["--discard-uncommitted"])
        .is(1, &["sync in progress"], &[])
        .judge(APP, "holds", "a stopped operation");
}

#[test]
fn claudes_hook_answers_as_a_delete_with_no_word_and_ends_well_over_a_refusal() {
    let weave = Weave::new();
    append(&weave.clone_of(APP), ".git/info/exclude", ".env\n");
    let removed = |seat: &Seat| {
        let input = weave.sb.root.join(seat.name);
        let hook = serde_json::json!({
            "hook_event_name": "WorktreeRemove",
            "worktree_path": seat.dir,
        });
        std::fs::write(&input, hook.to_string()).unwrap();
        let mut hook = weave.command(&weave.root, &["workweave", "--claude-hook"]);
        hook.stdin(std::fs::File::open(&input).unwrap());
        weave.told(hook)
    };
    let seat = weave.seat("quiet");
    write(&seat.at(APP), ".env", "secret\n");
    removed(&seat).is(0, &[], &["a checkout: names now: ignored files"]);
    assert!(!seat.dir.exists());
    let seat = weave.seat("edited");
    append(&seat.at(APP), "README", "mine\n");
    removed(&seat).is(0, &["edits dirty"], &[]);
    assert!(seat.dir.exists());
}

#[test]
fn a_retire_takes_hidden_edits_and_ignored_files_and_asks_after_the_landing() {
    let weave = Weave::new();
    append(&weave.clone_of(APP), ".git/info/exclude", ".env\n");
    let seat = weave.seat("hidden");
    write(&seat.at(APP), ".env", "secret\n");
    let hide = ["update-index", "--assume-unchanged", "README"];
    weave.git(&seat.at(LIB), &hide);
    append(&seat.at(LIB), "README", "hidden\n");
    seat.retire().is(
        0,
        &["retired workweave"],
        &[
            "a checkout: asks now: hidden edits",
            "a checkout: names now: ignored files",
        ],
    );

    let seat = weave.seat("untracked");
    write(&seat.at(PROJECT), "notes", "mine\n");
    seat.retire()
        .is(1, &[REFUSED_AFTER_THE_LANDING, "edits dirty"], &[])
        .judge(PROJECT, "holds", "edits");
}

#[test]
fn a_missing_folder_stops_a_retire_before_the_landing() {
    let weave = Weave::new();
    let seat = weave.seat("missing");
    std::fs::rename(seat.at(APP), weave.sb.root.join("away")).unwrap();
    let told = seat.retire();
    assert_eq!(told.exit, 1);
    assert!(told.said.contains("its folder is gone"), "{}", told.said);
    assert!(told.compared.is_none());
}

/// `cargo` is a stand-in, so the one of the machine writes nothing in the
/// seats.
#[cfg(unix)]
#[test]
fn rwvs_part_of_a_generated_file_is_kept_unasked_and_the_persons_part_asked_about() {
    let mut weave = Weave::seeded(Seed::default().integration());
    weave.path = Some(common::cargo_stand_in_path(&weave.sb.root.join("bin")));
    let app = weave.clone_of(APP);
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    weave.commit_in(&app, "src/lib.rs", "");
    weave.commit_in(&app, "Cargo.toml", manifest);
    weave.rwv(&weave.root, &["lock", "--commit"]);
    weave.rwv(&weave.root, &["doctor", "--fix"]);
    let project = weave.clone_of(PROJECT);
    weave.git(&project, &["add", "-A"]);
    weave.git(&project, &["commit", "-qm", "generated"]);

    let seat = weave.seat("clean");
    write(&seat.dir, "target/debug/app", "built\n");
    seat.delete(&[])
        .is(0, GOES, &["an entry: names now: a declared entry"]);
    let region = "\"local/remotes/app\"";
    for (name, file, had, now) in [
        ("lock", "Cargo.lock", "version", "# changed\nversion"),
        (
            "members",
            "Cargo.toml",
            region,
            "\"local/remotes/app\", \"mine\"",
        ),
        (
            "shown",
            "proj.code-workspace",
            "\".*\"\n",
            "\".*\", \"mine\"\n",
        ),
    ] {
        let seat = weave.seat(name);
        let at = seat.at(PROJECT).join(file);
        let text = std::fs::read_to_string(&at).unwrap();
        assert!(text.contains(had), "{text}");
        std::fs::write(&at, text.replacen(had, now, 1)).unwrap();
        seat.delete(&[]).is(
            1,
            &["edits dirty", file],
            &["a checkout: asks no more: edits, for they are rwv's"],
        );
    }
    for (name, file, had, now) in [
        (
            "resolver",
            "Cargo.toml",
            "resolver = \"2\"",
            "resolver = \"3\"",
        ),
        (
            "depth",
            "proj.code-workspace",
            "MaxDepth\": 3",
            "MaxDepth\": 4",
        ),
    ] {
        let seat = weave.seat(name);
        let at = seat.at(PROJECT).join(file);
        let text = std::fs::read_to_string(&at).unwrap();
        assert!(text.contains(had), "{text}");
        std::fs::write(&at, text.replacen(had, now, 1)).unwrap();
        seat.delete(&[])
            .is(1, &["edits dirty", file], &[])
            .judge(PROJECT, "holds", "edits");
    }
}
