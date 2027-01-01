//! A clone's record of a checkout whose folder was deleted by hand. Whichever
//! verb needs it gone, what only it holds is in a restore point first, and a
//! lock, a stopped operation or a record that does not read keeps it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;

const MEMBER: &str = "local/acme/alpha";
const PROJECT: &str = "projects/demo";
const BRANCH: &str = "demo--feat";

struct Weave {
    _tmp: tempfile::TempDir,
    primary: PathBuf,
    workweave: PathBuf,
    /// Where a person's own checkouts of the clones are.
    own: PathBuf,
}

impl Weave {
    fn new() -> Self {
        let tmp = common::tempdir().unwrap();
        let primary = tmp.path().join("ws");
        std::fs::create_dir_all(primary.join("projects")).unwrap();
        let origin = common::under(tmp.path(), "origins/acme/alpha.git");
        std::fs::create_dir_all(origin.parent().unwrap()).unwrap();
        common::init_bare_repo_with_commit(&origin);
        ends(0, &primary, &["init", "demo", "--history", "linear"]);
        let url = common::file_url(&origin);
        ends(0, &primary, &["member", "add", &url]);
        ends(0, &primary, &["lock"]);
        ends(0, &primary, &CREATE);
        Self {
            workweave: tmp.path().join(".workweaves").join(BRANCH),
            own: tmp.path().join("own"),
            primary,
            _tmp: tmp,
        }
    }

    fn clone_of(&self, place: &str) -> PathBuf {
        common::under(&self.primary, place)
    }

    /// The workweave's checkout of `place`, on no branch.
    fn detached(&self, place: &str) -> PathBuf {
        let at = common::under(&self.workweave, place);
        common::git_in(&at, &["checkout", "--quiet", "--detach"]);
        at
    }

    fn own_checkout(&self) -> PathBuf {
        let at = self.own.to_str().unwrap();
        let add = ["worktree", "add", "--quiet", "--detach", at];
        common::git_in(self.clone_of(MEMBER), &add);
        self.own.clone()
    }

    /// Delete the workweave's folder by hand, with its branches, and leave the
    /// clones' records of its checkouts.
    fn without_its_workweave(&self) {
        std::fs::remove_dir_all(&self.workweave).unwrap();
        for place in [MEMBER, PROJECT] {
            common::git_in(self.clone_of(place), &["branch", "-D", BRANCH]);
        }
    }
}

const CREATE: [&str; 5] = ["workweave", "create", "--project", "demo", "feat"];
/// The same name on another branch, which leaves nothing for the records.
const ANEW: [&str; 7] = [
    "workweave",
    "create",
    "--project",
    "demo",
    "feat",
    "--new-branch",
    "anew",
];
const FIX: [&str; 2] = ["doctor", "--fix"];

fn text(out: &Output) -> String {
    let [stdout, stderr] = [&out.stdout, &out.stderr].map(|s| String::from_utf8_lossy(s));
    format!("{stdout}{stderr}")
}

fn ends(status: i32, dir: &Path, args: &[&str]) -> String {
    let out = common::rwv().args(args).current_dir(dir).output().unwrap();
    let said = text(&out);
    assert_eq!(out.status.code(), Some(status), "rwv {args:?}: {said}");
    said
}

fn stage(checkout: &Path, name: &str, holds: &str) -> String {
    std::fs::write(checkout.join(name), holds).unwrap();
    common::git_in(checkout, &["add", name]);
    let named = format!(":{name}");
    common::git_in(checkout, &["rev-parse", &named])
        .trim()
        .into()
}

fn commit(checkout: &Path, name: &str, holds: &str) -> String {
    stage(checkout, name, holds);
    common::git_in(checkout, &["commit", "--quiet", "-m", name]);
    common::git_in(checkout, &["rev-parse", "HEAD"])
        .trim()
        .into()
}

fn private_dir(checkout: &Path) -> PathBuf {
    let at = common::git_in(checkout, &["rev-parse", "--absolute-git-dir"]);
    PathBuf::from(at.trim())
}

fn stop_a_rebase(checkout: &Path) {
    let base = commit(checkout, "both", "base\n");
    let theirs = commit(checkout, "both", "theirs\n");
    common::git_in(checkout, &["checkout", "--quiet", &base]);
    commit(checkout, "both", "mine\n");
    let rebase = common::git()
        .args(["rebase", &theirs])
        .current_dir(checkout)
        .output()
        .unwrap();
    assert!(!rebase.status.success(), "fixture: {}", text(&rebase));
}

/// Something a checkout holds: the ids of what only it has, and the words that
/// tell of it.
struct State {
    name: &'static str,
    goes: bool,
    says: &'static str,
    make: fn(&Path) -> Vec<String>,
}

const STATES: [State; 7] = [
    State {
        name: "nothing",
        goes: true,
        says: "",
        make: |_| Vec::new(),
    },
    State {
        name: "a staged file",
        goes: true,
        says: "marked for the next commit: new",
        make: |at| vec![stage(at, "new", "staged\n")],
    },
    State {
        name: "a commit on no branch, and a staged file",
        goes: true,
        says: "commit ",
        make: |at| vec![commit(at, "lone", "lone\n"), stage(at, "new", "staged\n")],
    },
    State {
        name: "a ref of its own",
        goes: true,
        says: "refs/worktree/mine (",
        make: |at| {
            let stood = common::git_in(at, &["rev-parse", "HEAD"]);
            let lone = commit(at, "lone", "lone\n");
            common::git_in(at, &["update-ref", "refs/worktree/mine", &lone]);
            common::git_in(at, &["checkout", "--quiet", stood.trim()]);
            vec![lone]
        },
    },
    State {
        name: "a lock",
        goes: false,
        says: "it is locked: on a disk",
        make: |at| {
            let dir = at.to_str().unwrap();
            let lock = ["worktree", "lock", "--reason", "on a disk", dir];
            common::git_in(at, &lock);
            Vec::new()
        },
    },
    State {
        name: "a stopped rebase",
        goes: false,
        says: "a rebase stopped in it",
        make: |at| {
            stop_a_rebase(at);
            Vec::new()
        },
    },
    State {
        name: "an index that does not read",
        goes: false,
        says: "could not be read",
        make: |at| {
            commit(at, "lone", "lone\n");
            std::fs::write(private_dir(at).join("index"), "no index").unwrap();
            Vec::new()
        },
    },
];

/// Every ref of `clone`, and every file of its records of checkouts.
fn stands(clone: &Path) -> (String, BTreeMap<PathBuf, Vec<u8>>) {
    let mut files = BTreeMap::new();
    let mut dirs = vec![clone.join(".git").join("worktrees")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let at = entry.path();
            match at.is_dir() {
                true => dirs.push(at),
                false => drop(files.insert(at.clone(), std::fs::read(&at).unwrap())),
            }
        }
    }
    (common::git_in(clone, &["for-each-ref"]), files)
}

fn has_a_record(clone: &Path, gone: &Path) -> bool {
    let all = common::git_in(clone, &["worktree", "list", "--porcelain"]);
    let named = gone.file_name().unwrap().to_str().unwrap();
    all.lines()
        .any(|line| line.starts_with("worktree ") && line.ends_with(named))
}

/// `said`, by a verb that let the record of `gone` go, names each restore point,
/// and those have all of `held`.
fn assert_kept(state: &State, clone: &Path, gone: &Path, held: &[String], said: &str) {
    let name = state.name;
    assert!(!has_a_record(clone, gone), "{name}: {said}");
    let refs = common::git_in(clone, &["rev-list", "--all", "--objects"]);
    for id in held {
        assert!(refs.contains(id.as_str()), "{name}: {id} is lost: {said}");
    }
    let told = said.contains("is kept as restore point ");
    assert_eq!(told, !held.is_empty(), "{name}: {said}");
    assert!(said.contains(state.says), "{name}: {said}");
}

#[test]
fn doctor_keeps_what_the_record_of_a_persons_own_checkout_holds_or_leaves_it() {
    for state in &STATES {
        let w = Weave::new();
        let (gone, clone) = (w.own_checkout(), w.clone_of(MEMBER));
        let held = (state.make)(&gone);
        std::fs::remove_dir_all(&gone).unwrap();
        let before = stands(&clone);
        if state.goes {
            let said = ends(0, &w.primary, &FIX);
            assert_kept(state, &clone, &gone, &held, &said);
            continue;
        }
        let told = ends(0, &w.primary, &["doctor"]);
        assert!(told.contains(state.says), "{}: {told}", state.name);
        for _ in 0..2 {
            let said = ends(0, &w.primary, &FIX);
            assert!(said.contains(state.says), "{}: {said}", state.name);
            assert_eq!(stands(&clone), before, "{}: {said}", state.name);
        }
    }
}

#[test]
fn the_word_that_forgets_a_checkout_lets_a_stopped_operation_go_and_no_lock() {
    for state in &STATES {
        let w = Weave::new();
        let (gone, clone) = (w.own_checkout(), w.clone_of(MEMBER));
        let mut held = (state.make)(&gone);
        let is_stopped = state.name == "a stopped rebase";
        if is_stopped {
            held.push(
                common::git_in(&gone, &["rev-parse", "ORIG_HEAD"])
                    .trim()
                    .into(),
            );
        }
        std::fs::remove_dir_all(&gone).unwrap();
        let before = stands(&clone);
        let word = ["doctor", "--fix", "--forget-gone-workspace"];
        let word = [word.as_slice(), &[gone.to_str().unwrap()]].concat();
        if state.goes {
            let said = ends(0, &w.primary, &word);
            assert_kept(state, &clone, &gone, &held, &said);
        } else if is_stopped {
            let said = ends(0, &w.primary, &word);
            assert!(!has_a_record(&clone, &gone), "{said}");
        } else {
            let said = ends(1, &w.primary, &word);
            assert!(said.contains(state.says), "{}: {said}", state.name);
            assert_eq!(stands(&clone), before, "{}: {said}", state.name);
        }
    }
}

#[test]
fn a_create_keeps_what_the_records_in_its_place_hold_or_refuses_before_it_writes() {
    for (state, place) in STATES.iter().flat_map(|s| [(s, MEMBER), (s, PROJECT)]) {
        let w = Weave::new();
        let other = w.detached(if place == MEMBER { PROJECT } else { MEMBER });
        let (gone, clone) = (w.detached(place), w.clone_of(place));
        let held = (state.make)(&gone);
        stage(&other, "beside", "beside\n");
        w.without_its_workweave();
        let all = || [MEMBER, PROJECT].map(|place| stands(&w.clone_of(place)));
        let before = all();
        if state.goes {
            let said = ends(0, &w.primary, &ANEW);
            let refs = common::git_in(&clone, &["rev-list", "--all", "--objects"]);
            for id in &held {
                assert!(refs.contains(id.as_str()), "{}: {id}: {said}", state.name);
            }
            assert!(
                !said.contains("left as it stands"),
                "{}: {said}",
                state.name
            );
            let kept = said.matches("is kept as restore point").count();
            assert_eq!(kept, 1 + held.len().min(1), "{}: {said}", state.name);
            continue;
        }
        let said = ends(1, &w.primary, &ANEW);
        assert!(said.contains(state.says), "{}: {said}", state.name);
        assert_eq!(all(), before, "{}: {said}", state.name);
        assert!(!w.workweave.exists(), "{}: {said}", state.name);
    }
}

#[test]
fn a_create_under_its_old_name_brings_a_gone_workweave_back_with_what_it_held() {
    let comes = |s: &&State| s.goes || s.name != "an index that does not read";
    for state in STATES.iter().filter(comes) {
        let w = Weave::new();
        let places = [MEMBER, PROJECT].map(|place| common::under(&w.workweave, place));
        let held = places.each_ref().map(|at| (state.make)(at));
        let read = |args: &[&str]| places.each_ref().map(|at| common::git_in(at, args));
        let all = || {
            let head = read(&["rev-parse", "HEAD", "--symbolic-full-name", "HEAD"]);
            (head, read(&["diff", "--cached", "--raw"]))
        };
        let before = all();
        let told = ends(0, &w.primary, &["workweave", "list", "--project", "demo"]);
        assert!(told.contains("feat"), "{told}");
        std::fs::remove_dir_all(&w.workweave).unwrap();
        let told = ends(0, &w.primary, &["doctor"]);
        let line = common::advised_command(&told, "rwv workweave create");

        let clones = || [MEMBER, PROJECT].map(|place| stands(&w.clone_of(place)));
        let recorded = clones();
        if state.name == "a lock" {
            let said = ends(1, &w.primary, &CREATE);
            assert_eq!(clones(), recorded, "{said}");
            assert!(!w.workweave.exists(), "{said}");
            let lines = printed(&said);
            assert_eq!(lines.len(), 2, "{said}");
            lines.iter().for_each(|line| type_it(line, &w.primary));
        }
        let ran = common::run_advised(&line, &w.primary);

        let said = text(&ran);
        assert!(ran.status.success(), "{}: {said}", state.name);
        assert_eq!(all(), before, "{}: {said}", state.name);
        for (place, held) in [MEMBER, PROJECT].iter().zip(&held) {
            let clone = w.clone_of(place);
            let refs = common::git_in(
                &clone,
                &["rev-list", "--all", "--objects", "--indexed-objects"],
            );
            let at = common::under(&w.workweave, place);
            for id in held {
                let has = refs.contains(id.as_str())
                    || common::git_in(&at, &["ls-files", "--stage"]).contains(id.as_str())
                    || common::git_in(&at, &["rev-list", "--reflog"]).contains(id.as_str());
                assert!(has, "{}: {id}: {said}", state.name);
            }
        }
        let healthy = ends(0, &w.workweave, &["doctor"]);
        assert!(
            !healthy.contains("workweave-drift"),
            "{}: {healthy}",
            state.name
        );
    }
}

/// The record of a checkout on no branch brings it back with all it held. Here
/// its branch and its log are gone, or it is locked, or its index does not read.
#[test]
fn update_and_member_add_leave_a_member_whose_record_stays_and_go_on() {
    let origin = |w: &Weave| {
        let url = ["remote", "get-url", "origin"];
        common::git_in(w.clone_of(MEMBER), &url).trim().to_owned()
    };
    for verb in ["update", "member add"] {
        let detached = [
            "a commit on no branch, and a staged file",
            "a ref of its own",
            "a stopped rebase",
        ];
        for state in STATES.iter().filter(|s| !detached.contains(&s.name)) {
            let w = Weave::new();
            let (gone, clone) = (common::under(&w.workweave, MEMBER), w.clone_of(MEMBER));
            let held = (state.make)(&gone);
            let record = private_dir(&gone);
            std::fs::remove_dir_all(&gone).unwrap();
            if state.goes {
                let branch = format!("refs/heads/{BRANCH}");
                common::git_in(&clone, &["update-ref", "-d", &branch]);
                std::fs::remove_dir_all(record.join("logs")).unwrap();
            }
            let before = stands(&clone);
            let url = origin(&w);
            let args = match verb {
                "update" => vec!["update"],
                _ => vec!["member", "add", &url],
            };
            if state.goes {
                let said = ends(0, &w.workweave, &args);
                let refs = common::git_in(&clone, &["rev-list", "--all", "--objects"]);
                for id in &held {
                    assert!(refs.contains(id.as_str()), "{}: {id}: {said}", state.name);
                }
                assert!(gone.join(".git").is_file(), "{}: {said}", state.name);
                assert!(
                    !said.contains("left as it stands"),
                    "{}: {said}",
                    state.name
                );
                let kept = said.contains("is kept as restore point");
                assert!(kept || held.is_empty(), "{verb}, {}: {said}", state.name);
                continue;
            }
            let said = ends(3, &w.workweave, &args);
            for named in [state.says, MEMBER] {
                let said = said.replace('\\', "/");
                assert!(said.contains(named), "{verb}, {}: {said}", state.name);
            }
            assert_eq!(stands(&clone), before, "{verb}, {}: {said}", state.name);
            assert!(!gone.exists(), "{verb}, {}: {said}", state.name);
        }
    }
}

/// Each command between backquotes in `said` that starts with `git`.
fn printed(said: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for line in said.split('`').skip(1).step_by(2) {
        if line.starts_with("git ") && !lines.iter().any(|had| had == line) {
            lines.push(line.to_owned());
        }
    }
    lines
}

fn type_it(line: &str, dir: &Path) {
    let ran = common::run_advised(line, dir);
    assert!(ran.status.success(), "{line}: {}", text(&ran));
}

#[test]
fn the_unlock_line_works_as_printed_also_through_a_link() {
    for through_a_link in [false, cfg!(unix)] {
        let w = Weave::new();
        let gone = w.detached(MEMBER);
        w.detached(PROJECT);
        common::git_in(&gone, &["worktree", "lock", gone.to_str().unwrap()]);
        w.without_its_workweave();
        if through_a_link {
            let container = w.workweave.parent().unwrap();
            let elsewhere = container.with_file_name("elsewhere");
            std::fs::rename(container, &elsewhere).unwrap();
            repoweave::symlink::create(
                &elsewhere,
                container,
                repoweave::symlink::LinkTarget::Directory,
            )
            .unwrap();
        }
        let said = ends(1, &w.primary, &ANEW);
        let lines = printed(&said);
        assert_eq!(lines.len(), 1, "{said}");
        type_it(&lines[0], &w.primary);
        ends(0, &w.primary, &ANEW);
    }
}

#[test]
fn the_line_that_unlocks_a_removed_members_checkout_works_as_printed() {
    let w = Weave::new();
    let at = common::under(&w.workweave, MEMBER);
    common::git_in(&at, &["worktree", "lock", at.to_str().unwrap()]);
    let remove = ["member", "remove", MEMBER, "--delete"];

    let said = ends(3, &w.workweave, &remove);

    let lines = printed(&said);
    assert_eq!(lines.len(), 1, "{said}");
    assert!(!lines[0].contains(r"\\"), "{said}");
    type_it(&lines[0], &w.primary);
    std::fs::remove_dir_all(&at).unwrap();
    common::git_in(w.clone_of(MEMBER), &["worktree", "prune"]);
    let left = common::git_in(w.clone_of(MEMBER), &["worktree", "list"]);
    assert_eq!(left.lines().count(), 1, "{left}");
}

#[test]
fn a_stopped_rebase_goes_on_by_the_lines_printed() {
    for end in ["rebase --continue", "rebase --abort"] {
        let w = Weave::new();
        let gone = w.own_checkout();
        stop_a_rebase(&gone);
        let mine = common::git_in(&gone, &["rev-parse", "ORIG_HEAD"]);
        std::fs::remove_dir_all(&gone).unwrap();
        let said = ends(0, &w.primary, &FIX);
        let lines = printed(&said);
        let [repair, restore, ..] = &lines[..] else {
            panic!("{said}")
        };
        std::fs::create_dir(&gone).unwrap();
        type_it(repair, &w.primary);
        type_it(restore, &w.primary);
        let both = std::fs::read_to_string(gone.join("both")).unwrap();
        assert!(both.contains("theirs") && both.contains("mine"), "{both}");
        let line = lines.iter().find(|line| line.ends_with(end)).unwrap();
        if end == "rebase --continue" {
            stage(&gone, "both", "settled\n");
            common::git_in(&gone, &["config", "core.editor", "true"]);
        }
        type_it(line, &w.primary);
        assert_eq!(common::git_in(&gone, &["status", "--porcelain"]), "");
        let stands_on = common::git_in(&gone, &["rev-parse", "HEAD"]);
        assert_eq!(stands_on == mine, end == "rebase --abort");
        ends(0, &w.primary, &FIX);
    }
}

#[test]
fn commits_only_a_submodule_of_it_has_keep_the_record_and_come_back_by_the_lines_printed() {
    let w = Weave::new();
    let sub = w.own.with_file_name("sub.git");
    common::init_bare_repo_with_commit(&sub);
    let gone = w.own_checkout();
    let allow = ["-c", "protocol.file.allow=always"];
    let add = ["submodule", "--quiet", "add", sub.to_str().unwrap(), "sub"];
    common::git_in(&gone, &[allow.as_slice(), &add].concat());
    common::git_in(&gone, &["commit", "--quiet", "-m", "sub"]);
    common::git_in(&gone, &["branch", "with-sub"]);
    let lone = commit(&gone.join("sub"), "lone", "lone\n");
    std::fs::remove_dir_all(&gone).unwrap();
    let before = stands(&w.clone_of(MEMBER));
    let said = ends(0, &w.primary, &FIX);
    assert!(said.contains(&lone[..7]), "{said}");
    assert_eq!(stands(&w.clone_of(MEMBER)), before);
    std::fs::create_dir(&gone).unwrap();
    let lines = printed(&said);
    assert_eq!(lines.len(), 3, "{said}");
    lines.iter().for_each(|line| type_it(line, &w.primary));
    common::git_in(gone.join("sub"), &["cat-file", "-e", &lone]);
}

#[test]
fn one_fix_brings_back_the_projects_checkout_and_the_members() {
    let w = Weave::new();
    let both = [MEMBER, PROJECT].map(|place| common::under(&w.workweave, place));
    for at in &both {
        stage(at, "new", "staged\n");
        std::fs::remove_dir_all(at).unwrap();
    }
    let said = text(
        &common::rwv()
            .args(FIX)
            .current_dir(&w.primary)
            .output()
            .unwrap(),
    );
    for at in &both {
        let status = common::git_in(at, &["status", "--porcelain"]);
        assert!(status.contains("A  new"), "{status}{said}");
    }
}

#[test]
fn taking_a_checkout_away_leaves_the_record_of_a_gone_one_inside_it() {
    for take in [
        &["workweave", "delete", "feat"][..],
        &["member", "remove", MEMBER, "--delete"][..],
    ] {
        let weave = Weave::new();
        let member = common::under(&weave.workweave, MEMBER);
        let inside = member.join("inside");
        let add = ["worktree", "add", "--quiet", "--detach"];
        common::git_in(
            &member,
            &[&add[..], &[inside.to_str().unwrap()][..]].concat(),
        );
        stage(&inside, "mine", "mine\n");
        std::fs::remove_dir_all(&inside).unwrap();

        let from = match take[0] {
            "workweave" => &weave.primary,
            _ => &weave.workweave,
        };
        let said = ends(0, from, take);

        assert!(!member.exists(), "{take:?}: {said}");
        let clone = weave.clone_of(MEMBER);
        assert!(has_a_record(&clone, &inside), "{take:?}: {said}");
    }
}
