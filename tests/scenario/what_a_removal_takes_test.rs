//! What `rwv workweave delete` and `rwv land --retire` do with each thing that
//! can stand in a workweave: every state is made in a workweave of its own.

use crate::common;
use common::pause::Paused;
use common::scenario_sandbox::{Machine, Remote, Repo, Sandbox, Seed};
use repoweave::symlink::LinkTarget;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub(super) const APP: &str = "local/remotes/app";
pub(super) const LIB: &str = "local/remotes/lib";
pub(super) const PROJECT: &str = "projects/proj";

pub(super) struct Weave {
    pub(super) sb: Sandbox,
    pub(super) root: PathBuf,
    /// The folders tools are looked for in, where not those of the machine.
    pub(super) path: Option<OsString>,
}

/// A workweave of its own for one state.
pub(super) struct Seat<'a> {
    pub(super) of: &'a Weave,
    pub(super) name: &'static str,
    pub(super) dir: PathBuf,
}

/// One removal: how it ended, and what it said.
pub(super) struct Told {
    pub(super) exit: i32,
    pub(super) said: String,
}

impl Weave {
    pub(super) fn new() -> Self {
        Self::seeded(Seed::default())
    }

    pub(super) fn seeded(seed: Seed) -> Self {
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

    pub(super) fn command(&self, at: &Path, args: &[&str]) -> Command {
        let mut command = self.sb.rwv_command(at, args);
        command.envs(self.path.iter().map(|path| ("PATH", path)));
        command
    }

    pub(super) fn rwv(&self, at: &Path, args: &[&str]) -> String {
        let out = self.command(at, args).output().unwrap();
        let said = said(&out);
        assert!(out.status.success(), "rwv {args:?}:\n{said}");
        said
    }

    pub(super) fn git(&self, at: &Path, args: &[&str]) -> String {
        self.sb.git_ok(at, args)
    }

    /// The weave's own clone of `repo`.
    pub(super) fn clone_of(&self, repo: &str) -> PathBuf {
        common::under(&self.root, repo)
    }

    pub(super) fn remote_of(&self, repo: Repo) -> PathBuf {
        self.sb.remote_store(Remote::origin(repo))
    }

    pub(super) fn has_branch(&self, repo: &str, seat: &Seat) -> bool {
        let named = format!("refs/heads/{}", seat.branch());
        let get = ["show-ref", "--verify", "-q", &named];
        self.sb.git(&self.clone_of(repo), &get).status.success()
    }

    pub(super) fn commit_in(&self, at: &Path, file: &str, text: &str) -> String {
        write(at, file, text);
        self.git(at, &["add", file]);
        self.git(at, &["commit", "-qm", file]);
        self.git(at, &["rev-parse", "HEAD"])
    }

    pub(super) fn cloned_elsewhere(&self, repo: Repo) -> PathBuf {
        let (from, at) = (self.remote_of(repo), self.sb.root.join("elsewhere"));
        let clone = ["clone", "-q", from.to_str().unwrap(), at.to_str().unwrap()];
        self.git(&self.sb.root, &clone);
        at
    }

    /// Somebody else's `branch` at the remote of `repo`.
    pub(super) fn pushed_elsewhere(&self, repo: Repo, branch: &str) {
        let elsewhere = self.cloned_elsewhere(repo);
        self.git(&elsewhere, &["checkout", "-qb", branch]);
        self.commit_in(&elsewhere, "theirs", "theirs\n");
        self.git(&elsewhere, &["push", "-q", "origin", branch]);
    }

    /// A commit made in `clone` that its remote has.
    pub(super) fn publish_from(&self, clone: &Path) {
        self.commit_in(clone, "published", "published\n");
        let push = ["push", "-q", "origin", "HEAD:refs/heads/published"];
        self.git(clone, &push);
    }

    /// An ignored file, a hook and a config value in `clone`.
    pub(super) fn set_up(&self, clone: &Path) {
        append(clone, ".git/info/exclude", ".env\n");
        write(clone, ".env", "secret\n");
        let hook = common::under(clone, ".git/hooks/pre-commit");
        common::write_executable(&hook, "#!/bin/sh\n");
        self.git(clone, &["config", "my.key", "value"]);
    }

    pub(super) fn seat(&self, name: &'static str) -> Seat<'_> {
        self.rwv(&self.root, &["workweave", "create", name]);
        let dir = self.sb.workweave_container(Machine::A);
        let dir = dir.join(format!("proj--{name}"));
        Seat {
            of: self,
            name,
            dir,
        }
    }

    /// `file` as a restore point `told` names has it.
    pub(super) fn kept_text(&self, told: &Told, file: &str) -> String {
        let named = told.said.split("restore point ").skip(1);
        let mut named = named.filter_map(|after| after.split_whitespace().next());
        let read = |name: &str| {
            let at = format!("refs/rwv/backup/{name}:{file}");
            let show = |repo| self.sb.git(&self.clone_of(repo), &["show", &at]);
            let found = [APP, LIB, PROJECT].map(show);
            let found = found.iter().find(|out| out.status.success())?;
            Some(String::from_utf8(found.stdout.clone()).unwrap())
        };
        let found = named.find_map(read);
        found.unwrap_or_else(|| panic!("no {file} is kept:\n{}", told.said))
    }

    pub(super) fn told(&self, mut run: Command) -> Told {
        Told::of(&run.output().unwrap())
    }
}

impl Seat<'_> {
    pub(super) fn at(&self, repo: &str) -> PathBuf {
        common::under(&self.dir, repo)
    }

    pub(super) fn branch(&self) -> String {
        format!("proj--{}", self.name)
    }

    pub(super) fn delete(&self, words: &[&str]) -> Told {
        let args = [&["workweave", "delete", self.name][..], words].concat();
        self.of.told(self.of.command(&self.of.root, &args))
    }

    /// A workweave of the same name on the branch the last one left.
    fn opened_again(&self) -> &Self {
        let create = ["workweave", "create", self.name, "--branch", &self.branch()];
        self.of.rwv(&self.of.root, &create);
        self
    }

    pub(super) fn retire(&self) -> Told {
        let args = ["land", "--retire"];
        self.of.told(self.of.command(&self.dir, &args))
    }

    /// A clone of `from` where the checkout of `repo` stood.
    pub(super) fn clone_instead(&self, repo: &str, from: &Path) -> PathBuf {
        let at = self.at(repo);
        std::fs::remove_dir_all(&at).unwrap();
        self.clone_to(from, repo)
    }

    pub(super) fn clone_to(&self, from: &Path, to: &str) -> PathBuf {
        let at = self.at(to);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        let (from, to) = (from.to_str().unwrap(), at.to_str().unwrap());
        self.of.git(&self.dir, &["clone", "-q", from, to]);
        at
    }
}

impl Told {
    pub(super) fn of(out: &Output) -> Self {
        Self {
            exit: out.status.code().unwrap(),
            said: said(out),
        }
    }

    /// How the run ended, and that it printed each of `says`.
    #[track_caller]
    pub(super) fn is(&self, exit: i32, says: &[&str]) -> &Self {
        assert_eq!(self.exit, exit, "{}", self.said);
        for says in says {
            assert!(self.said.contains(says), "{says:?} in:\n{}", self.said);
        }
        self
    }

    /// The lines printed that bring back what was kept.
    pub(super) fn ways_back(&self) -> Vec<&str> {
        let lines = self.said.lines();
        lines
            .filter_map(|line| line.split("this brings it back: ").nth(1))
            .collect()
    }

    /// It printed none of `what`.
    #[track_caller]
    pub(super) fn says_none_of(&self, what: &[&str]) -> &Self {
        for what in what {
            assert!(!self.said.contains(what), "{what:?} in:\n{}", self.said);
        }
        self
    }
}

pub(super) fn said(out: &Output) -> String {
    [&out.stdout, &out.stderr]
        .map(|text| String::from_utf8_lossy(text).into_owned())
        .concat()
}

pub(super) fn write(at: &Path, file: &str, text: &str) {
    let file = common::under(at, file);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

pub(super) fn append(at: &Path, file: &str, text: &str) {
    let file = common::under(at, file);
    let had = std::fs::read_to_string(&file).unwrap();
    std::fs::write(file, had + text).unwrap();
}

pub(super) fn link(to: &Path, at: &Path, kind: LinkTarget) {
    repoweave::symlink::create(to, at, kind).unwrap();
}

const GOES: &[&str] = &["dropped the record of"];
const SET_UP: [&str; 5] = [".env", "hook", "pre-commit", "my.key", "exclude line"];

#[test]
fn an_edit_is_asked_about_hidden_from_git_or_not_and_kept_by_the_word() {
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
        .is(1, &["edits dirty", "untracked", "rwv.toml"]);
    let told = seat.delete(&["--discard-uncommitted"]);
    told.is(0, &["discarded edits: local/remotes/app", "README"]);
    let list = weave.rwv(&weave.root, &["restore-point", "list"]);
    assert!(list.contains(APP), "{list}");
    let ways_back = told.ways_back();
    let of_the_app = ways_back.iter().find(|line| line.contains(APP)).unwrap();
    let words: Vec<&str> = of_the_app.split_whitespace().skip(1).collect();
    weave.rwv(&weave.root, &words);
    let text = std::fs::read_to_string(weave.clone_of(APP).join("README")).unwrap();
    assert_eq!(text, "app\nchanged\n");
    weave.git(&weave.clone_of(APP), &["checkout", "-q", "--", "README"]);
    weave.git(
        &weave.clone_of(APP),
        &["rm", "-q", "--cached", "--ignore-unmatch", "staged"],
    );
    for file in ["staged", "untracked"] {
        std::fs::remove_file(weave.clone_of(APP).join(file)).unwrap();
    }

    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let seat = weave.seat(if flag.contains("skip") {
            "skip"
        } else {
            "assume"
        });
        weave.git(&seat.at(APP), &["update-index", flag, "README"]);
        append(&seat.at(APP), "README", "hidden\n");
        seat.delete(&[]).is(
            1,
            &["README (git is told not to look at it)", "update-index"],
        );
        let told = seat.delete(&["--discard-uncommitted"]);
        told.is(0, &["edited or untracked file (README)"]);
        assert_eq!(weave.kept_text(&told, "README"), "app\nhidden\n");
    }
}

#[test]
fn ignored_files_go_and_a_sparse_checkouts_missing_ones_are_no_change() {
    let weave = Weave::new();
    append(&weave.clone_of(APP), ".git/info/exclude", ".env\n");
    let seat = weave.seat("ignored");
    write(&seat.at(APP), ".env", "secret\n");
    seat.delete(&[]).is(
        0,
        &["local/remotes/app: 1 ignored went, kept nowhere: .env"],
    );
    weave.commit_in(&weave.clone_of(LIB), "deep/file", "deep\n");
    weave.rwv(&weave.root, &["lock", "--commit"]);
    let seat = weave.seat("sparse");
    weave.git(&seat.at(LIB), &["sparse-checkout", "set", "nothing"]);
    assert!(!seat.at(LIB).join("deep").exists());
    seat.delete(&[]).is(0, GOES);
}

#[test]
fn a_checkout_whose_link_to_its_clone_is_gone_is_refused_whoever_lists_the_member() {
    let weave = Weave::new();
    let seat = weave.seat("listed");
    write(&seat.at(APP), "notes", "mine\n");
    std::fs::remove_file(seat.at(APP).join(".git")).unwrap();
    seat.delete(&[])
        .is(1, &["no link to its clone", "worktree repair"]);
    std::fs::write(seat.at(APP).join(".git"), "").unwrap();
    seat.delete(&[])
        .is(1, &["names no git directory", "worktree repair"]);

    let seat = weave.seat("project");
    std::fs::remove_file(seat.at(PROJECT).join(".git")).unwrap();
    let told = seat.delete(&[]);
    assert_eq!(told.exit, 1);
    assert!(
        told.said.contains("is not a linked checkout"),
        "{}",
        told.said
    );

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
    write(added, "new", "mine\n");
    std::fs::remove_file(added.join(".git")).unwrap();
    seat.delete(&[]).is(1, &["no link to its clone"]);
    assert!(added.join("notes").exists() && added.join("new").exists());
}

const LEFT: &str = "rwv land: left: workweave";

#[test]
fn a_locked_checkout_is_met_before_anything_goes_and_a_refusal_leaves_no_trace() {
    let weave = Weave::new();
    let seat = weave.seat("locked");
    let lib = seat.at(LIB);
    let lock = ["worktree", "lock", "--reason", "leave this"];
    weave.git(&lib, &[&lock[..], &[lib.to_str().unwrap()]].concat());
    seat.delete(&[])
        .is(1, &["it is locked (leave this)", "worktree unlock"]);
    assert!(seat.at(APP).exists() && lib.exists());
    assert!(!seat.dir.join(".rwv-deleting").exists());

    append(&lib, "README", "since\n");
    weave.git(&lib, &["worktree", "unlock", lib.to_str().unwrap()]);
    seat.delete(&[]).is(1, &["edits dirty", "README"]);
    seat.delete(&["--discard-uncommitted"])
        .is(0, &["kept as restore point"]);

    let seat = weave.seat("landed");
    let lib = seat.at(LIB);
    weave.git(&lib, &["worktree", "lock", lib.to_str().unwrap()]);
    seat.retire()
        .is(1, &["it is locked", "worktree unlock"])
        .says_none_of(&[LEFT, "fast-forwarded"]);
    assert!(seat.at(APP).exists());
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
    seat.delete(&[]).is(1, &["edits dirty", "since"]);

    let (seat, nest) = cut("broken");
    weave.commit_in(&nest, "since", "since\n");
    std::fs::remove_file(nest.join(".git/HEAD")).unwrap();
    seat.delete(&[]).is(1, &["could not be read", "vendor/lib"]);
}

#[test]
fn a_delete_killed_once_a_checkout_was_gone_is_ended_by_the_next_and_what_it_kept_is_named() {
    let weave = Weave::new();
    let seat = weave.seat("gone");
    write(&seat.at(APP), "typed", "typed\n");
    let words = ["workweave", "delete", "gone", "--discard-uncommitted"];
    let command = weave.command(&weave.root, &words);
    let pause = weave.sb.root.join("pause");
    let held = Paused::spawn(command, "remove-deleted", &pause);
    held.unwrap().kill();
    assert!(!seat.at(APP).exists());
    let told = seat.delete(&["--discard-uncommitted"]);
    let told = told.is(0, &["when a removal was cut short"]);
    assert_eq!(weave.kept_text(told, "typed"), "typed\n");
    let doctor = weave.told(weave.command(&weave.root, &["doctor", "--all"]));
    doctor.is(0, &[]).says_none_of(&["[error"]);
}

const EVERY_WORD: &[&str] = &[
    "--discard-uncommitted",
    "--discard-unlanded",
    "--discard-unpublished",
    "--discard-unrecognized",
];

/// Refused with and without every word, naming the way on, and no trace left.
fn is_refused_whole(seat: &Seat, says: &[&str]) {
    for words in [&[][..], EVERY_WORD] {
        let told = seat.delete(words);
        told.is(1, &[&[LIB][..], says].concat());
        for file in [format!("{APP}/README"), format!("{PROJECT}/rwv.toml")] {
            assert!(seat.at(&file).exists(), "{file}: {}", told.said);
        }
        assert!(!seat.dir.join(".rwv-deleting").exists(), "{}", told.said);
    }
}

#[test]
fn a_fast_forward_killed_in_a_member_is_refused_until_its_verb_ends_it() {
    let weave = Weave::new();
    let seat = weave.seat("advancing");
    weave.commit_in(&seat.at(LIB), "next", "next\n");
    weave.rwv(&seat.dir, &["lock", "--commit"]);
    weave.git(&seat.at(LIB), &["reset", "-q", "--hard", "HEAD~1"]);
    let update = weave.command(&seat.dir, &["update"]);
    let pause = weave.sb.root.join("pause");
    let held = Paused::spawn(update, "advance-marked", &pause);
    held.unwrap().kill();
    is_refused_whole(&seat, &["rwv update"]);
    weave.rwv(&seat.dir, &["update"]);
    seat.delete(&["--discard-unlanded"]).is(0, &[]);
}

#[test]
fn a_carry_stopped_in_a_member_is_refused_until_its_verb_ends_it() {
    let weave = Weave::new();
    let seat = weave.seat("carrying");
    let (clone, branch) = (weave.clone_of(LIB), seat.branch());
    write(&seat.at(LIB), "README", "mine\n");
    let elsewhere = weave.sb.root.join("elsewhere");
    let at = elsewhere.to_str().unwrap();
    weave.git(&clone, &["worktree", "add", "-q", "--detach", at, &branch]);
    let moved = weave.commit_in(&elsewhere, "README", "theirs\n");
    let branch = format!("refs/heads/{branch}");
    weave.git(&clone, &["update-ref", &branch, &moved]);
    weave.git(&clone, &["worktree", "remove", at]);
    let merge = ["doctor", "--fix", "--merge-edited-drift", LIB];
    let pause = weave.sb.root.join("pause");
    let held = Paused::spawn(weave.command(&seat.dir, &merge), "carry-attaching", &pause);
    weave.git(&clone, &["update-ref", "-d", &branch]);
    let stopped = said(&held.unwrap().release());
    assert!(stopped.contains("no longer exists"), "{stopped}");
    is_refused_whole(&seat, &["--merge-edited-drift"]);
}

#[test]
fn a_missing_folder_is_refused_and_a_missing_workweave_goes_with_what_only_its_records_hold() {
    let weave = Weave::new();
    let seat = weave.seat("member");
    std::fs::rename(seat.at(APP), weave.sb.root.join("away")).unwrap();
    seat.delete(&[]).is(
        1,
        &["its folder is gone", "update`", "--discard-uncommitted`"],
    );
    seat.delete(&["--discard-uncommitted"])
        .is(0, &["its clone's record of it went"]);

    let seat = weave.seat("branchless");
    let branch = format!("refs/heads/{}", seat.branch());
    write(&seat.at(APP), "staged", "staged\n");
    weave.git(&seat.at(APP), &["add", "staged"]);
    let record = weave.git(&seat.at(APP), &["rev-parse", "--absolute-git-dir"]);
    std::fs::rename(seat.at(APP), weave.sb.root.join("branchless")).unwrap();
    std::fs::remove_file(Path::new(&record).join("logs/HEAD")).unwrap();
    weave.git(&weave.clone_of(APP), &["update-ref", "-d", &branch]);
    let says = ["its folder is gone", "Make the folder "];
    seat.retire().is(1, &says).says_none_of(&["mkdir"]);
    let told = seat.delete(&[]);
    told.is(1, &says).says_none_of(&["mkdir"]);
    std::fs::create_dir(seat.at(APP)).unwrap();
    let printed = told.said.split('`').skip(1).step_by(2);
    let lines: Vec<&str> = printed.filter(|line| line.starts_with("git ")).collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    for line in lines {
        let words: Vec<&str> = line.split_whitespace().skip(1).collect();
        weave.git(&weave.root, &words);
    }
    for (file, text) in [("README", "app\n"), ("staged", "staged\n")] {
        let back = std::fs::read_to_string(seat.at(APP).join(file)).unwrap();
        assert_eq!(back, text);
    }

    let gone = |name| {
        let seat = weave.seat(name);
        let app = seat.at(APP);
        weave.git(&app, &["checkout", "-q", "--detach"]);
        weave.commit_in(&app, "alone", "alone\n");
        write(&app, "staged", "staged\n");
        weave.git(&app, &["add", "staged"]);
        seat
    };
    let seat = gone("emptied");
    let app = seat.at(APP);
    let alone = weave.git(&app, &["rev-parse", "HEAD"]);
    weave.git(&app, &["rm", "-q", "-r", "--cached", "."]);
    std::fs::rename(&app, weave.sb.root.join("emptied")).unwrap();
    seat.delete(&[]).is(1, &["its folder is gone"]);
    let told = seat.delete(&["--discard-uncommitted"]);
    told.is(
        0,
        &["discarded detached commits: local/remotes/app", &alone[..7]],
    );
    let kept = ["for-each-ref", "--contains", &alone, "refs/rwv/backup"];
    assert_ne!(weave.git(&weave.clone_of(APP), &kept), "");
    let ways_back = told.ways_back();
    let onto_a_branch = ways_back
        .iter()
        .find(|line| line.starts_with("git "))
        .unwrap();
    let onto_a_branch = onto_a_branch.replace("<name>", "back");
    let words: Vec<&str> = onto_a_branch.split_whitespace().skip(1).collect();
    weave.git(&weave.root, &words);
    let back = weave.git(&weave.clone_of(APP), &["rev-parse", "back"]);
    assert_eq!(back, alone);
    weave.git(&weave.clone_of(APP), &["branch", "-q", "-D", "back"]);

    let seat = gone("whole");
    std::fs::rename(&seat.dir, weave.sb.root.join("whole")).unwrap();
    let told = seat.delete(&[]);
    told.is(0, &["marked for the next commit: staged"]);
    assert_eq!(weave.kept_text(&told, "staged"), "staged\n");
    assert_eq!(weave.kept_text(&told, "alone"), "alone\n");

    let seat = weave.seat("landing");
    let land = weave.command(&seat.dir, &["land"]);
    weave.commit_in(&seat.at(APP), "landed", "landed\n");
    let held = Paused::spawn(land, "recorded", &weave.sb.root.join("landing"));
    held.unwrap().kill();
    write(&seat.at(PROJECT), "staged", "staged\n");
    weave.git(&seat.at(PROJECT), &["add", "staged"]);
    std::fs::rename(seat.at(PROJECT), weave.sb.root.join("projects")).unwrap();
    let told = seat.delete(&["--discard-unlanded"]);
    told.is(0, &["marked for the next commit: staged"]);
    assert_eq!(weave.kept_text(&told, "staged"), "staged\n");

    let seat = gone("locked");
    let app = seat.at(APP);
    weave.git(&app, &["worktree", "lock", app.to_str().unwrap()]);
    std::fs::rename(&seat.dir, weave.sb.root.join("locked")).unwrap();
    seat.delete(&[]).is(1, &["it is locked", "worktree unlock"]);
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
        match name {
            "clean" => told
                .is(0, &["the link went, and what it leads to stays"])
                .says_none_of(&["its folder was gone"]),
            _ => told.is(1, &["a link to ", "marked for the next commit"]),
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
    seat.delete(&[]).is(0, GOES);
    drop(away);

    let seat = weave.seat("mine");
    weave.git(&seat.at(LIB), &["checkout", "-q", "--detach"]);
    weave.commit_in(&seat.at(LIB), "alone", "alone\n");
    seat.delete(&[]).is(1, &["detached with unpushed commits"]);
    seat.delete(&["--discard-unlanded"])
        .is(0, &["discarded detached commits", "the checked-out commit"]);

    for (name, held) in [
        ("bisect", "refs/bisect/bad"),
        ("tool", "refs/worktree/keep"),
    ] {
        let seat = weave.seat(name);
        let app = seat.at(APP);
        let commit = ["commit-tree", "-p", "HEAD", "-m", name, "HEAD^{tree}"];
        let commit = weave.git(&app, &commit);
        weave.git(&app, &["update-ref", held, &commit]);
        seat.delete(&[])
            .is(0, &["discarded detached commits: local/remotes/app", held]);
        let kept = ["for-each-ref", "--contains", &commit, "refs/rwv/backup"];
        assert_ne!(weave.git(&weave.clone_of(APP), &kept), "");
    }

    let seat = weave.seat("undone");
    weave.commit_in(&seat.at(APP), "undone", "undone\n");
    weave.git(&seat.at(APP), &["reset", "-q", "--hard", "HEAD~1"]);
    seat.delete(&[]).is(0, GOES);
}

#[test]
fn a_branch_moved_from_elsewhere_leaves_no_edits_and_the_commit_it_left_is_kept() {
    let weave = Weave::new();
    let clone = weave.clone_of(APP);
    let seat = weave.seat("moved");
    let left = weave.commit_in(&seat.at(APP), "left", "left\n");
    let branch = format!("refs/heads/{}", seat.branch());
    weave.git(&clone, &["update-ref", &branch, "HEAD"]);
    let told = seat.delete(&[]);
    told.is(0, &["discarded detached commits: local/remotes/app"])
        .says_none_of(&["discarded edits"]);
    let kept = ["for-each-ref", "--format=%(objectname)", "refs/rwv/backup"];
    assert_eq!(weave.git(&clone, &kept), left);

    let seat = weave.seat("edited");
    weave.commit_in(&seat.at(APP), "left", "left\n");
    append(&seat.at(APP), "README", "mine\n");
    let branch = format!("refs/heads/{}", seat.branch());
    weave.git(&clone, &["update-ref", &branch, "HEAD"]);
    seat.delete(&[]).is(1, &["README"]);
    let told = seat.delete(&["--discard-uncommitted"]);
    told.is(0, &["edited or untracked file (README)"]);
    assert_eq!(weave.kept_text(&told, "left"), "left\n");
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
        seat.delete(words).is(
            1,
            &["a clone of its own", "branch main", "Move the clone out"],
        );
    }

    let seat = weave.seat("stands");
    let clone = seat.clone_instead(APP, &from);
    let linked = weave.sb.root.join("linked");
    let add = ["worktree", "add", "-q", "--detach"];
    weave.git(&clone, &[&add[..], &[linked.to_str().unwrap()]].concat());
    seat.delete(&[]).is(1, &["linked stands on it"]);

    let seat = weave.seat("published");
    let clone = seat.clone_instead(APP, &from);
    weave.publish_from(&clone);
    weave.set_up(&clone);
    seat.delete(&[]).is(0, &SET_UP);

    let from_now_on = |clone: &Path, at: &str| {
        weave.git(clone, &["remote", "set-url", "origin", at]);
    };
    let seat = weave.seat("fetched");
    from_now_on(&seat.clone_instead(APP, &from), "ssh://127.0.0.1:1/x");
    seat.delete(&[]).is(0, GOES);

    let seat = weave.seat("folder");
    let gone = weave.sb.root.join("gone.git");
    weave.git(
        &from,
        &["clone", "-q", "--bare", ".", gone.to_str().unwrap()],
    );
    seat.clone_instead(APP, &gone);
    std::fs::remove_dir_all(&gone).unwrap();
    seat.delete(&[])
        .is(1, &["branch main", "Move the clone out"]);
}

#[test]
fn a_checkout_of_another_clone_goes_named_and_no_word_covers_what_is_in_it() {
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
    let elsewhere = other.to_str().unwrap();
    let named = ["1 ignored went, kept nowhere: .env", elsewhere];
    let seat = instead("ignored");
    write(&seat.at(APP), ".env", "secret\n");
    seat.delete(&[]).is(0, &named);
    let list = weave.git(&other, &["worktree", "list", "--porcelain"]);
    let as_git_says = seat.dir.to_str().unwrap().replace('\\', "/");
    assert!(list.contains(&as_git_says), "{list}");

    let seat = instead("retired");
    write(&seat.at(APP), ".env", "secret\n");
    seat.retire()
        .is(0, &[&["retired workweave"][..], &named].concat());

    let seat = instead("edited");
    append(&seat.at(APP), "README", "mine\n");
    for words in [&[][..], &["--discard-uncommitted"]] {
        seat.delete(words).is(1, &["README", elsewhere]);
    }

    let seat = instead("alone");
    weave.git(&seat.at(APP), &["checkout", "-q", "--detach"]);
    weave.commit_in(&seat.at(APP), "alone", "alone\n");
    for words in [&[][..], &["--discard-unlanded"]] {
        seat.delete(words)
            .is(1, &["the checked-out commit", elsewhere]);
    }
    assert_eq!(
        weave.git(&other, &["for-each-ref", "refs/rwv/backup"]),
        "",
        "nothing of rwv's is written there"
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
        &["local/remotes/lib: 1 ignored went, kept nowhere: .env"],
    );
    assert!(!weave.has_branch(LIB, landed));
    weave.commit_in(&mine.at(LIB), "mine", "mine\n");
    mine.delete(&[])
        .is(3, &[".env", "left: local/remotes/lib proj--mine"]);
    assert!(weave.has_branch(LIB, mine));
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
        .is(3, &["is pinned by proj release"]);

    let seat = weave.seat("silent");
    weave.commit_in(&seat.at(APP), "silent", "silent\n");
    weave.git(&seat.at(APP), &["push", "-q", "origin", &seat.branch()]);
    weave.rwv(&seat.dir, &["land"]);
    let away = weave.sb.unreachable(Remote::origin(Repo::App));
    seat.delete(&[])
        .is(0, GOES)
        .says_none_of(&["unconfirmed", "left: "]);
    drop(away);
}

#[test]
fn a_colleagues_fetched_branch_stays_in_the_clone_though_the_server_dropped_it() {
    let weave = Weave::new();
    let clone = weave.clone_of(APP);
    let server = weave.remote_of(Repo::App);
    let seat = weave.seat("pruned");
    let (own, alike) = (seat.branch(), format!("{}0", seat.branch()));
    weave.commit_in(&seat.at(APP), "mine", "mine\n");
    weave.git(&seat.at(APP), &["push", "-q", "origin", &own]);
    let theirs = [
        format!("{own}:refs/heads/colleague"),
        format!("{own}:refs/heads/{alike}"),
    ];
    weave.git(&clone, &["push", "-q", "origin", &theirs[0], &theirs[1]]);
    weave.git(&server, &["branch", "-D", "colleague", &alike, &own]);
    let has_copy = |of: &str| {
        let copies = ["branch", "-r", "--format=%(refname:short)"];
        let copies = weave.git(&clone, &copies);
        copies.lines().any(|copy| copy == format!("origin/{of}"))
    };
    assert!(has_copy("colleague") && has_copy(&alike) && has_copy(&own));

    let told = seat.delete(&[]);
    told.is(3, &["unlanded"]);
    assert!(has_copy(&own), "it stays with its branch: {}", told.said);
    let given_up = [
        "branch",
        "delete",
        &own,
        "--discard-unlanded",
        "--delete-remote",
    ];
    let said = weave.rwv(&weave.root, &given_up);
    assert!(!has_copy(&own), "{said}");
    assert!(has_copy("colleague"), "{said}");
    assert!(has_copy(&alike), "{said}");
}

#[test]
fn a_projects_branch_stays_with_a_members_and_what_else_is_in_the_clones_is_not_touched() {
    let weave = Weave::new();
    let seat = weave.seat("mine");
    weave.commit_in(&seat.at(APP), "mine", "mine\n");
    seat.delete(&[])
        .is(3, &["a member branch that belongs to it survives"]);
    assert!(weave.has_branch(PROJECT, &seat));

    let seat = weave.seat("beside");
    let app = seat.at(APP);
    weave.git(&app, &["branch", "own"]);
    append(&app, "README", "set aside\n");
    weave.git(&app, &["stash", "-q"]);
    seat.delete(&[]).is(0, GOES);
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
    seat.delete(&[]).is(0, &SET_UP).is(0, &["vendor/lib went"]);

    let seat = weave.seat("broken");
    let nest = inside(&seat);
    weave.commit_in(&nest, "mine", "mine\n");
    std::fs::remove_file(nest.join(".git/HEAD")).unwrap();
    seat.delete(&[]).is(1, &["could not be read", "vendor/lib"]);

    let seat = weave.seat("silent");
    let nest = inside(&seat);
    weave.commit_in(&nest, "mine", "mine\n");
    let asked = weave.sb.root.join("asked");
    let ssh = format!(
        "touch '{}'; echo the network is down >&2; false",
        asked.display()
    );
    weave.git(&nest, &["config", "core.sshCommand", &ssh]);
    weave.git(
        &nest,
        &["config", "remote.origin.url", "ssh://nowhere.invalid/lib"],
    );
    seat.delete(&["--discard-unpublished"]).is(
        0,
        &[
            "told as last fetched",
            "went for good, with no restore point: branch main",
        ],
    );
    assert!(!asked.exists());
    let seat = weave.seat("asked");
    let nest = inside(&seat);
    weave.commit_in(&nest, "mine", "mine\n");
    weave.git(&nest, &["config", "core.sshCommand", &ssh]);
    weave.git(
        &nest,
        &["config", "remote.origin.url", "ssh://nowhere.invalid/lib"],
    );
    seat.delete(&[])
        .is(1, &["and no answer from origin (the network is down"]);
    assert!(asked.exists());

    let seat = weave.seat("retired");
    weave.commit_in(&inside(&seat), "mine", "mine\n");
    seat.retire().is(
        3,
        &["the workweave will stay", LEFT, "vendor/lib: branch main"],
    );
    seat.delete(&["--discard-unpublished"])
        .is(0, &["went for good, with no restore point: branch main"]);
}

#[test]
fn what_nothing_declares_at_the_root_beside_a_checkout_or_a_project_is_asked_about() {
    let weave = Weave::new();
    let seat = weave.seat("mine");
    let places = ["notes", "local/remotes/beside", "projects/beside"];
    places.iter().for_each(|at| write(&seat.dir, at, "mine\n"));
    seat.delete(&[]).is(1, &places);
    seat.delete(&["--discard-unrecognized"])
        .is(0, &[&["with no backup"][..], &places].concat());

    let seat = weave.seat("retired");
    write(&seat.dir, "notes", "mine\n");
    seat.retire()
        .is(3, &["the workweave will stay", LEFT, "notes"]);
    assert!(seat.dir.join("notes").exists());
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
        &[
            "linked: a link to",
            mine.to_str().unwrap(),
            "1 entry declared to go with the workweave went: scratch",
        ],
    );
    assert!(mine.exists());

    let seat = weave.seat("copies");
    write(&weave.root, "older", "changed since\n");
    write(&seat.dir, "changed", "changed here\n");
    seat.delete(&[])
        .is(1, &["changed"])
        .says_none_of(&["changed, older"]);

    let with_a_clone_at = |name, at| {
        let seat = weave.seat(name);
        let clone = seat.clone_to(&weave.remote_of(Repo::Lib), at);
        weave.commit_in(&clone, "mine", "mine\n");
        seat
    };
    let seat = with_a_clone_at("deep", "scratch/as/deep");
    seat.delete(&[]).is(1, &["scratch/as/deep: branch main"]);
    let seat = with_a_clone_at("flat", "scratch/lib");
    seat.delete(&[]).is(1, &["scratch/lib: branch main"]);
    seat.delete(&["--discard-unpublished"])
        .is(0, &["went for good, with no restore point: branch main"]);
}

#[test]
fn a_clone_no_list_names_is_an_undeclared_entry_and_the_word_for_one_covers_what_is_in_it() {
    let weave = Weave::new();
    let from = weave.remote_of(Repo::Lib);
    let seat = weave.seat("aside");
    seat.clone_to(&from, "local/remotes/.lib.rwv-replaced");
    seat.delete(&[]).is(1, &[".lib.rwv-replaced"]);

    let seat = weave.seat("beside");
    seat.clone_to(&from, "local/remotes/extra");
    seat.delete(&[]).is(1, &["local/remotes/extra"]);

    let seat = weave.seat("tools");
    let clone = seat.clone_to(&from, "tools/x");
    append(&clone, "README", "mine\n");
    weave.git(&clone, &["stash", "-q"]);
    seat.delete(&[]).is(1, &["tools/x: edits set aside"]);
    seat.delete(&["--discard-unrecognized"]).is(
        0,
        &[
            "with no backup: tools",
            "went for good, with no restore point: edits set aside",
        ],
    );

    let seat = weave.seat("retired");
    let clone = seat.clone_to(&from, "tools/x");
    weave.commit_in(&clone, "mine", "mine\n");
    seat.retire().is(3, &[LEFT, "tools/x: branch main"]);
}

#[cfg(unix)]
pub(super) fn mode(at: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(at, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_folder_closed_to_its_owner_goes_and_one_of_another_user_or_a_root_is_refused_by_its_path() {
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
    seat.delete(&[]).is(0, GOES);
    let (seat, _) = closed("shut", 0o000);
    seat.delete(&[]).is(0, GOES);
    let (_seat, cache) = closed("others", 0o000);
    let mut delete = weave.command(&weave.root, &["workweave", "delete", "others"]);
    let not_me = nix::unistd::geteuid().as_raw() + 1;
    delete.env("RWV_TEST_EUID", not_me.to_string());
    weave
        .told(delete)
        .is(1, &["belong to another user", "cache"]);
    mode(&cache, 0o755);

    let seat = weave.seat("root");
    mode(&seat.dir, 0o311);
    let told = seat.delete(&[]);
    mode(&seat.dir, 0o755);
    told.is(1, &[&format!("failed to list {}", seat.dir.display())]);
    write(&seat.dir, "data/file", "mine\n");
    write(&seat.dir, "local/remotes/notes", "mine\n");
    mode(&seat.at("data"), 0o000);
    mode(&seat.at("local/remotes"), 0o311);
    seat.delete(&[])
        .is(1, &["disposable: data, local/remotes/notes."]);
}

#[test]
fn a_branch_others_land_into_stays_and_two_folders_of_one_name_are_refused() {
    let weave = Weave::new();
    let seat = weave.seat("above");
    weave.rwv(&seat.dir, &["workweave", "create", "kid"]);
    seat.delete(&[])
        .is(3, &["proj--kid lands into it", "adopted child workweave"]);
    assert!(!seat.dir.exists() && weave.has_branch(PROJECT, &seat));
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
}

/// A sync stopped on a conflict in `repo`, one file marked for the next commit.
fn stopped_sync<'a>(weave: &'a Weave, name: &'static str, repo: &str) -> Seat<'a> {
    let seat = weave.seat(name);
    weave.commit_in(&seat.at(repo), name, "here\n");
    weave.commit_in(&weave.clone_of(repo), name, "there\n");
    weave.rwv(&weave.root, &["lock", "--commit"]);
    let sync = weave.sb.rwv(&seat.dir, &["sync"]);
    assert!(!sync.status.success(), "{}", said(&sync));
    write(&seat.at(repo), "typed", "typed\n");
    weave.git(&seat.at(repo), &["add", "typed"]);
    seat
}

#[test]
fn an_operation_whose_project_checkout_is_gone_ends_with_the_workweave_and_keeps_what_is_staged() {
    let weave = Weave::new();
    let seat = stopped_sync(&weave, "stopped", PROJECT);
    std::fs::remove_dir_all(seat.at(PROJECT)).unwrap();
    let abort = weave.told(weave.command(&seat.dir, &["abort"]));
    abort.is(1, &["workweave delete stopped --project proj"]);
    let told = seat.delete(&[]);
    told.is(3, &["ends the operation", "unlanded"]);
    assert_eq!(weave.kept_text(&told, "typed"), "typed\n");
    assert!(!seat.dir.exists());
    assert!(
        weave.has_branch(PROJECT, &seat),
        "its commit has not landed"
    );

    let seat = stopped_sync(&weave, "whole", PROJECT);
    std::fs::remove_dir_all(&seat.dir).unwrap();
    let told = seat.delete(&[]);
    assert_eq!(
        weave.kept_text(told.is(3, &["unlanded"]), "typed"),
        "typed\n"
    );
    assert!(
        weave.has_branch(PROJECT, &seat),
        "its commit has not landed"
    );

    let seat = stopped_sync(&weave, "beside", APP);
    std::fs::remove_dir_all(seat.at(PROJECT)).unwrap();
    seat.delete(&[]).is(1, &["edits mid-operation"]);
    weave.git(&seat.at(APP), &["rebase", "--abort"]);
    seat.delete(&[]).is(3, &["ends the operation", "unlanded"]);
}

#[test]
fn a_rebase_of_a_persons_own_in_a_gone_checkout_is_refused_with_two_ways_on() {
    let weave = Weave::new();
    let stopped = |name| {
        let seat = weave.seat(name);
        weave.commit_in(&seat.at(APP), name, "here\n");
        weave.commit_in(&weave.clone_of(APP), name, "there\n");
        let rebase = weave.sb.git(&seat.at(APP), &["rebase", "main"]);
        assert!(!rebase.status.success());
        write(&seat.at(APP), "typed", "typed\n");
        weave.git(&seat.at(APP), &["add", "typed"]);
        std::fs::remove_dir_all(seat.at(APP)).unwrap();
        seat
    };
    let meant = &["--discard-uncommitted"];
    let printed = |told: &Told, start: &str| -> Vec<String> {
        let quoted = told.said.split('`').skip(1).step_by(2);
        let lines = quoted.filter(|line| line.starts_with(start));
        lines.map(str::to_owned).collect()
    };

    let seat = stopped("back");
    let told = seat.delete(meant);
    told.is(1, &["a rebase stopped in it", "make the folder"]);
    std::fs::create_dir(seat.at(APP)).unwrap();
    for line in printed(&told, "git ") {
        if !line.ends_with("--continue") {
            let words: Vec<&str> = line.split_whitespace().skip(1).collect();
            weave.git(&weave.root, &words);
        }
    }
    seat.delete(meant).is(3, &["unlanded"]);

    for (name, whole) in [("dropped", false), ("whole", true)] {
        let seat = stopped(name);
        if whole {
            std::fs::remove_dir_all(&seat.dir).unwrap();
        }
        let told = seat.delete(meant);
        told.is(1, &["a rebase stopped in it", "make the folder"]);
        let forget = printed(&told, "rwv ");
        let forget = forget
            .iter()
            .find(|line| line.contains("--forget"))
            .unwrap();
        let words: Vec<&str> = forget.split_whitespace().skip(1).collect();
        let forgot = weave.told(weave.command(&weave.root, &words));
        assert_eq!(weave.kept_text(&forgot, "typed"), "typed\n");
        seat.delete(meant).is(3, &["unlanded"]);
    }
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
        .is(1, &["sync in progress"]);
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
    removed(&seat).is(0, &[".env"]);
    assert!(!seat.dir.exists());
    let seat = weave.seat("edited");
    append(&seat.at(APP), "README", "mine\n");
    removed(&seat).is(0, &["edits dirty"]);
    assert!(seat.dir.exists());
}

#[test]
fn a_retire_names_ignored_files_and_asks_about_hidden_edits_before_the_landing() {
    let weave = Weave::new();
    append(&weave.clone_of(APP), ".git/info/exclude", ".env\n");
    let seat = weave.seat("hidden");
    write(&seat.at(APP), ".env", "secret\n");
    let index = |flag| weave.git(&seat.at(LIB), &["update-index", flag, "README"]);
    index("--assume-unchanged");
    append(&seat.at(LIB), "README", "hidden\n");
    seat.retire()
        .is(1, &["README (git is told not to look at it)"])
        .says_none_of(&[LEFT, "fast-forwarded"]);
    index("--no-assume-unchanged");
    weave.git(&seat.at(LIB), &["checkout", "-q", "--", "README"]);
    seat.retire().is(
        0,
        &["retired workweave", "1 ignored went, kept nowhere: .env"],
    );

    let seat = weave.seat("untracked");
    write(&seat.at(PROJECT), "notes", "mine\n");
    seat.retire().is(3, &[LEFT, "edits dirty"]);
}

#[test]
fn a_missing_folder_stops_a_retire_before_the_landing() {
    let weave = Weave::new();
    let seat = weave.seat("missing");
    std::fs::rename(seat.at(APP), weave.sb.root.join("away")).unwrap();
    let told = seat.retire();
    assert_eq!(told.exit, 1);
    assert!(told.said.contains("its folder is gone"), "{}", told.said);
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
    seat.delete(&[]).is(0, GOES);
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
        let changed = text.replacen(had, now, 1);
        std::fs::write(&at, &changed).unwrap();
        std::fs::write(weave.sb.root.join(name), changed).unwrap();
        let told = seat.delete(&[]);
        told.is(0, &["discarded edits: projects/proj", "generated", file]);
        assert_eq!(
            weave.kept_text(&told, file),
            std::fs::read_to_string(weave.sb.root.join(name)).unwrap()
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
        seat.delete(&[]).is(1, &["edits dirty", file]);
    }
}

/// Each run is killed as the checkout it removed went, till none is left.
#[test]
fn a_retire_with_no_checkout_left_ends_and_leaves_what_came_since_to_a_delete() {
    let weave = Weave::new();
    let seat = weave.seat("killed");
    weave.commit_in(&seat.at(APP), "work", "work\n");
    let mut kills = 0;
    while seat.at(PROJECT).exists() {
        let args: &[&str] = match kills {
            0 => &["land", "--retire"],
            _ => &["land", "--continue"],
        };
        let pause = weave.sb.root.join(format!("pause-{kills}"));
        let held = Paused::spawn(weave.command(&seat.dir, args), "remove-deleted", &pause);
        held.unwrap_or_else(|e| panic!("run {kills}: {e}")).kill();
        kills += 1;
        assert!(kills < 9);
    }
    std::fs::write(seat.dir.join("since"), "mine\n").unwrap();
    let told = weave.told(weave.command(&seat.dir, &["land", "--continue"]));
    assert_eq!(told.exit, 3, "{}", told.said);
    for said in ["since", "workweave delete killed"] {
        assert!(told.said.contains(said), "{said}: {}", told.said);
    }
    assert!(!told.said.contains("rwv update"), "{}", told.said);
    assert!(seat.dir.join("since").exists());
    assert!(!seat.dir.join(".rwv-op").exists(), "the landing is over");
    let deleted = seat.delete(&["--discard-unrecognized"]);
    assert_eq!(deleted.exit, 0, "{}", deleted.said);
    assert!(!seat.dir.exists());
    let doctor = weave.told(weave.command(&weave.root, &["doctor", "--all"]));
    assert_eq!(doctor.exit, 0, "{}", doctor.said);
    assert!(!doctor.said.contains("orphaned"), "{}", doctor.said);
}

/// Git keeps a branch for a bisect that goes back to it.
#[test]
fn a_branch_a_bisect_elsewhere_goes_back_to_stays_until_the_line_told_is_run() {
    let weave = Weave::new();
    let seat = weave.seat("bisected");
    let branch = seat.branch();
    weave.git(&seat.at(APP), &["checkout", "-q", "--detach"]);
    let elsewhere = weave.sb.root.join("elsewhere");
    let add = [
        "worktree",
        "add",
        "-q",
        elsewhere.to_str().unwrap(),
        &branch,
    ];
    weave.git(&weave.clone_of(APP), &add);
    let good = weave.git(&elsewhere, &["rev-parse", "HEAD"]);
    weave.commit_in(&elsewhere, "one", "one\n");
    weave.commit_in(&elsewhere, "two", "two\n");
    weave.git(&elsewhere, &["bisect", "start", "HEAD", &good]);

    let told = seat.delete(&["--discard-unlanded"]);
    let why = format!(
        "a bisect stopped in {} goes back to it",
        elsewhere.display()
    );
    told.is(3, &["remotes/app proj--bisected: checked-out", &why]);
    assert!(weave.has_branch(APP, &seat));

    let line = told.said.split('`').nth(1).unwrap();
    let words: Vec<_> = line.split(' ').collect();
    let ["git", "-C", at, words @ ..] = &words[..] else {
        panic!("{line}");
    };
    weave.git(Path::new(at), words);
    seat.opened_again()
        .delete(&["--discard-unlanded"])
        .is(0, &[]);
    assert!(!weave.has_branch(APP, &seat));
}

#[test]
fn a_branch_stays_while_a_checkout_has_a_head_that_cannot_be_read() {
    let weave = Weave::new();
    let clone = weave.clone_of(APP);
    let seat = weave.seat("unread");
    let elsewhere = weave.sb.root.join("elsewhere");
    let add = [
        "worktree",
        "add",
        "-q",
        "--detach",
        elsewhere.to_str().unwrap(),
    ];
    weave.git(&clone, &add);
    let head = common::under(&clone, ".git/worktrees/elsewhere/HEAD");
    let was = std::fs::read_to_string(&head).unwrap();
    std::fs::write(&head, "nonsense\n").unwrap();

    let told = seat.delete(&["--discard-unlanded"]);
    let why = format!("{} names no branch and no commit", head.display());
    told.is(
        3,
        &[
            "remotes/app proj--unread: unread",
            elsewhere.to_str().unwrap(),
            &why,
        ],
    );
    assert!(weave.has_branch(APP, &seat));

    std::fs::write(&head, was).unwrap();
    seat.opened_again()
        .delete(&["--discard-unlanded"])
        .is(0, &[]);
    assert!(!weave.has_branch(APP, &seat));
}
