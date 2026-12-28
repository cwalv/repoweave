//! A pin a person set stays until they say otherwise, whatever verb writes the
//! lock; and no pin is taken from what isn't the member's checkout.

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;

use common::{git_in, rwv, PushWorkspace};
use repoweave::symlink::{self, LinkTarget};

const PROJECT: &str = "p";
const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";

struct Weave {
    w: PushWorkspace,
    /// The primary, or a workweave.
    at: PathBuf,
}

impl Weave {
    fn new() -> Self {
        let w = common::build_workspace(PROJECT, &[(APP, "owned"), (LIB, "owned")]);
        let at = w.workspace.clone();
        let weave = Self { w, at };
        weave.done(&["lock", "--commit"]);
        weave
    }

    fn in_a_workweave() -> Self {
        let mut weave = Self::new();
        weave.done(&["workweave", "create", "--project", PROJECT, "w"]);
        let beside = weave.w.workspace.parent().unwrap().join(".workweaves");
        weave.at = beside.join(format!("{PROJECT}--w"));
        weave
    }

    fn run(&self, args: &[&str]) -> Output {
        rwv().args(args).current_dir(&self.at).output().unwrap()
    }

    #[track_caller]
    fn ends(&self, args: &[&str], exit: i32) -> String {
        let out = self.run(args);
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(out.status.code(), Some(exit), "rwv {args:?}:\n{said}");
        said
    }

    #[track_caller]
    fn done(&self, args: &[&str]) -> String {
        self.ends(args, 0)
    }

    #[track_caller]
    fn status(&self) -> String {
        let out = self.run(&["status"]);
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    }

    fn member(&self, repo: &str) -> PathBuf {
        self.at.join(repo)
    }

    fn project(&self) -> PathBuf {
        self.at.join("projects").join(PROJECT)
    }

    fn head_of(&self, repo: &str) -> String {
        git_in(self.member(repo), &["rev-parse", "HEAD"])
    }

    /// The pin of `repo` in the working lock.
    fn pin(&self, repo: &str) -> String {
        pin_in(
            &std::fs::read_to_string(self.project().join("rwv.lock")).unwrap(),
            repo,
        )
    }

    fn committed_pin(&self, repo: &str) -> String {
        pin_in(&git_in(self.project(), &["show", "HEAD:rwv.lock"]), repo)
    }

    /// The records the project's last commit has of `repo`.
    fn recorded(&self, repo: &str) -> Vec<String> {
        let format = "--format=%(trailers:key=Rwv-Repin,valueonly,unfold)";
        let all = git_in(self.project(), &["log", "-1", format]);
        let of_it = all.lines().filter(|line| line.contains(repo));
        of_it.map(str::to_owned).collect()
    }

    fn is_clean(&self) {
        assert_eq!(git_in(self.project(), &["status", "--porcelain"]), "");
    }
}

fn pin_in(lock: &str, repo: &str) -> String {
    let lock: serde_json::Value = serde_json::from_str(lock).unwrap();
    let pin = lock["repositories"][repo]["version"].as_str();
    pin.unwrap_or_else(|| panic!("no pin of {repo} in {lock:#}"))
        .to_owned()
}

fn commit_in(dir: &Path, file: &str) -> String {
    std::fs::write(dir.join(file), file).unwrap();
    git_in(dir, &["add", file]);
    git_in(dir, &["commit", "-qm", file]);
    git_in(dir, &["rev-parse", "HEAD"])
}

const NAMED: &str = "it was set by name";

#[test]
fn a_pin_set_by_name_stays_and_is_named_while_the_others_are_recorded() {
    for between in [false, true] {
        let weave = Weave::new();
        let lib = weave.member(LIB);
        let mut to = weave.head_of(LIB);
        let next = commit_in(&lib, "one");
        let tip = match between {
            true => {
                to = next;
                commit_in(&lib, "two")
            }
            false => {
                weave.done(&["lock", "--commit"]);
                next
            }
        };
        weave.done(&["member", "pin", LIB, &to, "--commit"]);
        assert!(weave.recorded(LIB)[0].ends_with(" member pin"));
        for app in ["a", "b"] {
            let app = commit_in(&weave.member(APP), app);
            let said = weave.ends(&["lock", "--commit"], 3);
            assert_eq!((weave.pin(LIB), weave.pin(APP)), (to.clone(), app));
            assert_eq!(said.matches(NAMED).count(), 1, "{said}");
            assert!(said.contains(&tip[..12]), "{said}");
            weave.is_clean();
        }
        let said = weave.ends(&["lock", "--commit"], 3);
        let back = format!("rwv member pin {LIB} HEAD --commit");
        assert!(said.contains(&back), "{said}");
        weave.done(&["member", "pin", LIB, "HEAD", "--commit"]);
        assert_eq!(weave.pin(LIB), tip);
        let next = commit_in(&lib, "three");
        weave.done(&["lock", "--commit"]);
        assert_eq!(weave.committed_pin(LIB), next);
    }
}

#[test]
fn it_stays_so_when_the_member_comes_to_stand_on_it_until_the_way_back_is_typed() {
    let weave = Weave::in_a_workweave();
    let lib = weave.member(LIB);
    let to = weave.head_of(LIB);
    let tip = commit_in(&lib, "one");
    weave.done(&["lock", "--commit"]);
    weave.done(&["member", "pin", LIB, &to, "--commit"]);
    git_in(&lib, &["reset", "-q", "--hard", &to]);
    let said = weave.done(&["lock"]);
    assert!(
        said.contains(NAMED),
        "nothing else is there to record: {said}"
    );
    git_in(&lib, &["reset", "-q", "--hard", &tip]);
    weave.ends(&["lock"], 3);
    assert_eq!(weave.pin(LIB), to);

    git_in(&lib, &["reset", "-q", "--hard", &to]);
    let said = weave.done(&["member", "pin", LIB, "HEAD", "--commit"]);
    assert!(said.contains("nothing to commit"), "{said}");
    let said = weave.done(&["lock", "--commit"]);
    assert!(!said.contains(NAMED), "{said}");
    let next = commit_in(&lib, "two");
    weave.done(&["lock", "--commit"]);
    assert_eq!(weave.committed_pin(LIB), next);
}

#[test]
fn a_pin_named_where_it_already_is_stays_there_too() {
    let weave = Weave::new();
    let to = weave.head_of(LIB);
    commit_in(&weave.member(LIB), "one");
    weave.done(&["member", "pin", LIB, &to, "--commit"]);
    let said = weave.ends(&["lock", "--commit"], 3);
    assert!(said.contains(NAMED), "{said}");
    assert_eq!(weave.pin(LIB), to);
}

/// Every way a pin in no commit yet comes to be a person's, and the commit that
/// takes it in with others.
#[test]
fn a_pin_no_commit_has_stays_and_the_commit_that_takes_it_in_says_whose_it_is() {
    type Set = fn(&Weave, &str, &str);
    let by_verb: Set = |weave, to, _| drop(weave.done(&["member", "pin", LIB, to]));
    let by_hand: Set = |weave, to, was| {
        let at = weave.project().join("rwv.lock");
        let lock = std::fs::read_to_string(&at).unwrap();
        // raw lock bytes: a pin typed in by hand is the subject.
        std::fs::write(&at, lock.replace(was, to)).unwrap();
    };
    for set in [by_verb, by_hand] {
        for beside_another in [false, true] {
            let weave = Weave::new();
            let to = weave.head_of(LIB);
            let was = commit_in(&weave.member(LIB), "one");
            weave.done(&["lock", "--commit"]);
            set(&weave, &to, &was);
            commit_in(&weave.member(APP), "app");
            let said = weave.ends(&["lock"], 3);
            assert!(said.contains(NAMED), "{said}");
            assert_eq!(weave.pin(LIB), to);

            if beside_another {
                let said = weave.done(&["member", "pin", APP, "HEAD", "--commit"]);
                assert!(said.contains("rwv.lock (edited)"), "{said}");
                assert_eq!(weave.committed_pin(LIB), was, "it is no pin of app's");
                assert_eq!(weave.pin(LIB), to);
            }
            weave.ends(&["lock", "--commit"], 3);
            assert_eq!(weave.committed_pin(LIB), to);
            let record = format!("\"{LIB}\" {was} {to} member pin");
            assert_eq!(weave.recorded(LIB), [record]);
            weave.ends(&["lock", "--commit"], 3);
            assert_eq!(weave.committed_pin(LIB), to);
        }
    }
}

/// What rwv wrote down of its own writes can no longer be read.
fn break_the_notes(weave: &Weave) {
    std::fs::write(weave.project().join(".rwv-owned-digests"), "{ not json").unwrap();
}

const UNKNOWN: &str = "nobody can say whether it was set by name";

/// Every commit that takes such a pin in, also once the notes were made anew.
#[test]
fn a_pin_nobody_can_say_who_set_is_recorded_as_that_and_stays_until_it_is_said() {
    let lock: &[&str] = &["lock", "--commit"];
    for (made_anew, manifest_too, taken_in_by, exit) in [
        (false, false, lock, 3),
        (false, false, &["lock", "--repo", APP, "--commit"], 3),
        (true, false, lock, 3),
        (true, true, lock, 3),
    ] {
        let weave = Weave::new();
        let to = weave.head_of(LIB);
        let was = commit_in(&weave.member(LIB), "one");
        weave.done(&["lock", "--commit"]);
        weave.done(&["member", "pin", LIB, &to]);
        commit_in(&weave.member(APP), "app");
        break_the_notes(&weave);
        if made_anew {
            weave.done(&["materialize"]);
        }
        if manifest_too {
            let manifest = weave.project().join("rwv.toml");
            let text = std::fs::read_to_string(&manifest).unwrap();
            let more = "\n[workweave]\ncopy = [\".env\"]\n";
            std::fs::write(&manifest, format!("{text}{more}")).unwrap();
        }
        weave.ends(taken_in_by, exit);
        assert_eq!(weave.committed_pin(LIB), to, "{taken_in_by:?}");
        let record = format!("\"{LIB}\" {was} {to} unknown");
        assert_eq!(weave.recorded(LIB), [record], "{taken_in_by:?}");

        std::fs::remove_file(weave.project().join(".rwv-owned-digests")).unwrap();
        let said = weave.ends(&["lock", "--commit"], 3);
        assert!(said.contains(UNKNOWN), "{taken_in_by:?}: {said}");
        assert_eq!(weave.pin(LIB), to);
        weave.done(&["member", "pin", LIB, "HEAD", "--commit"]);
        let said = weave.done(&["lock", "--commit"]);
        assert!(!said.contains(UNKNOWN), "{said}");
        assert_eq!(weave.committed_pin(LIB), was);
    }
}

/// `rwv lock --commit` moves no such pin on, so it isn't what helps.
#[test]
fn status_offers_the_line_that_moves_a_pin_the_lock_leaves() {
    for is_known in [true, false] {
        let weave = Weave::new();
        let to = weave.head_of(LIB);
        let tip = commit_in(&weave.member(LIB), "one");
        let said = weave.status();
        assert!(said.contains("rwv lock --commit"), "{said}");
        weave.done(&["lock", "--commit"]);
        weave.done(&["member", "pin", LIB, &to]);
        if !is_known {
            break_the_notes(&weave);
            weave.done(&["materialize"]);
        }
        let said = weave.status();
        let line = format!("rwv member pin {LIB} HEAD --commit");
        assert!(said.contains(&line), "{said}");
        assert_eq!(said.matches("rwv member pin").count(), 1, "{said}");
        assert!(!said.contains("rwv lock --commit"), "{said}");
        let whose = match is_known {
            true => "pin-set-by: name",
            false => "pin-set-by: nobody can say",
        };
        assert!(said.contains(whose), "{said}");
        weave.done(&["member", "pin", LIB, "HEAD", "--commit"]);
        assert_eq!(weave.committed_pin(LIB), tip);
        assert!(!weave.status().contains("pin-set-by"));
    }
}

impl Weave {
    /// `lib` one commit beyond a pin set by name.
    fn lib_beyond_its_pin(&self) {
        let to = self.head_of(LIB);
        commit_in(&self.member(LIB), "one");
        self.done(&["lock", "--commit"]);
        self.done(&["member", "pin", LIB, &to, "--commit"]);
    }

    /// Runs the lines `said` prints that start with `rwv`, below its choice
    /// for a pin set by name.
    fn follow(&self, said: &str) {
        assert!(said.contains("pin-set-by: name"), "{said}");
        assert!(!said.contains("lock --commit"), "{said}");
        let below = said.split_once("follow it from there on\n").unwrap().1;
        let lines = below.lines().map(str::trim);
        for line in lines.take_while(|line| line.starts_with("rwv ")) {
            let words: Vec<&str> = line.split_whitespace().skip(1).collect();
            self.done(&words);
        }
    }
}

#[test]
fn what_stops_over_a_pin_set_by_name_says_so_and_its_line_leads_on() {
    let weave = Weave::new();
    weave.lib_beyond_its_pin();
    weave.follow(&weave.ends(&["push", "--dry-run"], 1));
    weave.done(&["push"]);

    let weave = Weave::new();
    weave.done(&["branch", "create", "feat"]);
    weave.done(&["switch", "feat"]);
    weave.lib_beyond_its_pin();
    let feat = weave.head_of(LIB);
    weave.done(&["switch", "main"]);
    let push = ["push", "--dry-run", "--branch", "feat"];
    let said = weave.ends(&push, 1);
    assert_eq!(said.matches("    rwv switch feat\n").count(), 2, "{said}");
    weave.follow(&said.replace("nobody can say: its branch is not checked out here", "name"));
    assert_eq!(weave.committed_pin(LIB), feat);
    weave.done(&push);

    let weave = Weave::in_a_workweave();
    let there = &weave.w.workspace;
    commit_in(&there.join(LIB), "theirs");
    commit_in(&weave.member(APP), "mine");
    let run = |args: &[&str]| rwv().args(args).current_dir(there).output().unwrap();
    let to = git_in(there.join(LIB), &["rev-parse", "HEAD~1"]);
    assert!(run(&["lock", "--commit"]).status.success());
    assert!(run(&["member", "pin", LIB, &to, "--commit"])
        .status
        .success());
    weave.follow(&weave.ends(&["land"], 1));
    weave.done(&["land"]);
}

#[test]
fn the_lines_for_a_branch_not_checked_out_here_run_where_it_is() {
    let push = ["push", "--dry-run", "--branch", "feat"];
    let line = format!("member pin {LIB} HEAD --commit");
    for is_in_a_workweave in [false, true] {
        let mut weave = Weave::in_a_workweave();
        let primary = weave.w.workspace.clone();
        let seat = std::mem::replace(&mut weave.at, primary.clone());
        weave.done(&["branch", "create", "feat"]);
        weave.done(&["switch", "main"]);
        weave.at = seat.clone();
        weave.done(&["switch", "feat"]);
        weave.lib_beyond_its_pin();
        git_in(weave.member(LIB), &["push", "-q", "origin", "feat"]);
        if !is_in_a_workweave {
            weave.done(&["switch", &format!("{PROJECT}--w")]);
        }
        weave.at = primary;
        let said = weave.done(&push);
        assert!(said.contains("pin ahead"), "{said}");
        assert!(!said.contains("push --repo"), "all of it is pushed: {said}");
        assert!(!said.contains("lock --commit"), "{said}");
        let (whose, lines) = match is_in_a_workweave {
            true => (
                "name",
                format!(
                    "    rwv -C {} {line}\n",
                    repoweave::path_spelling::command_word(&seat)
                ),
            ),
            false => (
                "nobody can say",
                format!("    rwv switch feat\n    rwv {line}\n"),
            ),
        };
        assert!(said.contains(&format!("pin-set-by: {whose}")), "{said}");
        assert!(said.contains(&lines), "{said}");
    }
}

#[test]
fn a_port_onto_a_pin_set_by_name_says_so_and_its_line_leads_on() {
    let mut weave = Weave::in_a_workweave();
    commit_in(&weave.member(LIB), "ported");
    weave.done(&["lock", "--commit"]);
    let from = std::mem::replace(&mut weave.at, weave.w.workspace.clone());
    weave.done(&["workweave", "create", "--project", PROJECT, "v"]);
    weave.at = from.with_file_name(format!("{PROJECT}--v"));
    weave.lib_beyond_its_pin();
    weave.follow(&weave.ends(&["cherry-pick", &format!("{PROJECT}--w")], 1));
    weave.done(&["cherry-pick", &format!("{PROJECT}--w")]);
}

#[test]
fn doctor_names_the_line_that_moves_a_pin_set_by_name() {
    for (is_pushed, is_known) in [(false, true), (true, true), (true, false)] {
        let weave = Weave::new();
        let to = weave.head_of(LIB);
        commit_in(&weave.member(LIB), "one");
        weave.done(&["lock", "--commit"]);
        weave.done(&["member", "pin", LIB, &to]);
        if is_pushed {
            git_in(weave.member(LIB), &["push", "-q", "origin", "main"]);
        }
        if !is_known {
            break_the_notes(&weave);
            weave.done(&["materialize"]);
        }
        let of_the_pin = || {
            let out = String::from_utf8(weave.run(&["doctor"]).stdout).unwrap();
            out.lines()
                .find(|line| line.contains("pin/"))
                .map(str::to_owned)
        };
        let said = of_the_pin().unwrap();
        let why = match is_known {
            true => "leaves (set by name)",
            false => "leaves (nobody can say who set it: ",
        };
        let line = format!("`rwv member pin {LIB} HEAD --commit` records");
        assert!(said.contains(why) && said.contains(&line), "{said}");
        assert!(!said.contains("rwv lock --commit"), "{said}");
        weave.done(&["member", "pin", LIB, "HEAD", "--commit"]);
        assert_eq!(of_the_pin(), None);
    }
}

#[test]
fn a_pin_typed_in_with_a_member_added_by_hand_is_the_one_committed() {
    let weave = Weave::new();
    let project = weave.project();
    let to = weave.head_of(LIB);
    commit_in(&weave.member(LIB), "one");
    let [manifest, lock] =
        ["rwv.toml", "rwv.lock"].map(|file| std::fs::read_to_string(project.join(file)).unwrap());
    weave.done(&["member", "remove", LIB]);
    std::fs::write(project.join("rwv.toml"), manifest).unwrap();
    // raw lock bytes: a pin typed in by hand is the subject.
    std::fs::write(project.join("rwv.lock"), lock).unwrap();
    let said = weave.ends(&["lock", "--commit"], 3);
    assert!(said.contains(NAMED), "{said}");
    assert_eq!(weave.committed_pin(LIB), to);
    let record = format!("\"{LIB}\" none {to} member pin");
    assert_eq!(weave.recorded(LIB), [record]);
}

#[test]
fn a_first_pin_moved_by_name_before_any_commit_had_it_stays_where_it_was_named() {
    let weave = Weave::new();
    let to = weave.head_of(LIB);
    without_a_pin_of_lib(&weave);
    let tip = commit_in(&weave.member(LIB), "one");
    weave.done(&["update", "--remote"]);
    assert_eq!(weave.pin(LIB), tip, "rwv's own first pin");
    let said = weave.done(&["member", "pin", LIB, &to]);
    assert!(said.contains("leaves it there"), "{said}");
    weave.done(&["member", "pin", LIB, &to, "--commit"]);
    let record = format!("\"{LIB}\" none {to} member pin");
    assert_eq!(weave.recorded(LIB), [record]);
    let said = weave.ends(&["lock", "--commit"], 3);
    assert!(said.contains(NAMED), "{said}");
    assert_eq!(weave.committed_pin(LIB), to);
}

#[test]
fn a_pin_no_commit_has_stays_a_persons_where_the_member_comes_to_stand_on_it() {
    let weave = Weave::in_a_workweave();
    let lib = weave.member(LIB);
    let to = weave.head_of(LIB);
    commit_in(&lib, "one");
    weave.done(&["lock", "--commit"]);
    weave.done(&["member", "pin", LIB, &to]);
    git_in(&lib, &["reset", "-q", "--hard", &to]);
    weave.done(&["lock"]);
    commit_in(&lib, "two");
    let said = weave.ends(&["lock"], 3);
    assert!(said.contains(NAMED), "{said}");
    assert_eq!(weave.pin(LIB), to);
}

#[test]
fn a_pin_rwv_took_from_the_checkout_goes_on_with_it() {
    let weave = Weave::new();
    let lib = weave.member(LIB);
    for file in ["one", "two"] {
        let tip = commit_in(&lib, file);
        let said = weave.done(&["lock"]);
        assert!(!said.contains(NAMED), "{said}");
        assert_eq!(weave.pin(LIB), tip);
    }
    commit_in(&lib, "three");
    weave.done(&["member", "pin", LIB, "HEAD"]);
    let tip = commit_in(&lib, "four");
    weave.done(&["lock", "--commit"]);
    assert_eq!(weave.committed_pin(LIB), tip);
    assert_eq!(weave.recorded(LIB), Vec::<String>::new());

    weave.done(&["member", "pin", LIB, "HEAD~1", "--commit"]);
    let was = weave.pin(LIB);
    weave.done(&["member", "pin", LIB, "HEAD", "--commit"]);
    let record = format!("\"{LIB}\" {was} {tip} member pin HEAD");
    assert_eq!(weave.recorded(LIB), [record]);
}

fn without_a_pin_of_lib(weave: &Weave) {
    let at = weave.project().join("rwv.lock");
    let mut lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&at).unwrap()).unwrap();
    lock["repositories"].as_object_mut().unwrap().remove(LIB);
    // raw lock bytes: one member's entry taken out of the lock rwv wrote.
    std::fs::write(&at, format!("{lock:#}\n")).unwrap();
    git_in(weave.project(), &["commit", "-qam", "no pin of lib"]);
}

#[test]
fn a_first_pin_is_no_decision_and_leaves_no_record() {
    let weave = Weave::new();
    let to = weave.head_of(LIB);
    without_a_pin_of_lib(&weave);
    let tip = commit_in(&weave.member(LIB), "one");
    weave.done(&["member", "pin", LIB, &to]);
    weave.done(&["member", "pin", LIB, &to, "--commit"]);
    assert_eq!(weave.committed_pin(LIB), to);
    assert_eq!(weave.recorded(LIB), Vec::<String>::new());
    weave.done(&["lock", "--commit"]);
    assert_eq!(weave.committed_pin(LIB), tip);
}

#[test]
fn a_pin_whose_history_is_cut_off_stays_with_the_line_that_brings_it() {
    let weave = Weave::new();
    let project = weave.project();
    let pin = weave.pin(LIB);
    let id = git_in(&project, &["rev-parse", "HEAD"]);
    let git_dir = git_in(&project, &["rev-parse", "--absolute-git-dir"]);
    std::fs::write(Path::new(&git_dir).join("shallow"), format!("{id}\n")).unwrap();
    commit_in(&weave.member(LIB), "one");
    let said = weave.ends(&["lock"], 3);
    assert!(said.contains("nobody can say"), "{said}");
    assert!(said.contains("fetch --unshallow"), "{said}");
    assert_eq!(weave.pin(LIB), pin);
}

#[test]
fn update_from_the_remote_leaves_a_pin_set_by_name_and_records_the_others() {
    let weave = Weave::new();
    let first = weave.head_of(LIB);
    commit_in(&weave.member(LIB), "one");
    git_in(weave.member(LIB), &["push", "-q", "origin", "main"]);
    weave.done(&["lock", "--commit"]);
    weave.done(&["member", "pin", LIB, &first, "--commit"]);
    let app = commit_in(&weave.member(APP), "app");
    git_in(weave.member(APP), &["push", "-q", "origin", "main"]);
    let out = weave.run(&["update", "--remote", "--json"]);
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(3), "{said}");
    let told: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let left = serde_json::json!([{ "path": LIB, "pin": first }]);
    assert_eq!(told["left_pins"], left, "{told:#}");
    assert_eq!((weave.pin(LIB), weave.pin(APP)), (first, app));

    let app = commit_in(&weave.member(APP), "app-2");
    git_in(weave.member(APP), &["push", "-q", "origin", "main"]);
    weave.ends(&["update", "--remote"], 3);
    assert_eq!(
        weave.pin(APP),
        app,
        "over the pin its last run left uncommitted"
    );

    let tip = weave.head_of(LIB);
    let named = ["update", "--remote", "--reset-to-upstream", LIB];
    weave.done(&named);
    assert_eq!(weave.pin(LIB), tip, "the person named it to this verb");
}

fn stand_in(weave: &Weave, what: &str) {
    let place = weave.member(LIB);
    let branch = git_in(&place, &["symbolic-ref", "--short", "HEAD"]);
    let aside = weave.w._tmp.path().join("aside");
    std::fs::rename(&place, &aside).unwrap();
    let (_, remote) = weave
        .w
        .manifest_bares
        .iter()
        .find(|(path, _)| path == LIB)
        .unwrap();
    let remote = remote.to_str().unwrap();
    let other = weave.w._tmp.path().join("other");
    let clone_to = |to: &Path| {
        git_in(
            weave.w._tmp.path(),
            &["clone", "-q", remote, to.to_str().unwrap()],
        );
    };
    match what {
        "a full clone" => {
            clone_to(&place);
            git_in(&place, &["switch", "-qc", &branch]);
        }
        "a checkout of the clone" => {
            clone_to(&other);
            let place = place.to_str().unwrap();
            git_in(&other, &["worktree", "add", "-q", "-b", &branch, place]);
        }
        _ => {
            clone_to(&other);
            git_in(&other, &["switch", "-qc", &branch]);
            symlink::create(&other, &place, LinkTarget::Directory).unwrap();
        }
    }
}

#[test]
fn no_pin_is_taken_from_what_stands_in_a_members_place_and_nothing_is_asked_where_none_moves() {
    for what in ["a full clone", "a checkout of the clone", "a link to"] {
        let weave = Weave::in_a_workweave();
        stand_in(&weave, what);
        commit_in(&weave.member(APP), "app");
        weave.done(&["lock"]);

        let own = commit_in(&weave.member(LIB), "only here");
        let app = commit_in(&weave.member(APP), "app-2");
        let lock = std::fs::read(weave.project().join("rwv.lock")).unwrap();
        for args in [&["lock"][..], &["lock", "--commit"]] {
            let said = weave.ends(args, 1);
            assert!(said.contains(what), "{said}");
            assert!(said.contains(&own[..12]), "{said}");
            assert!(said.contains("the weave's own clone lacks"), "{said}");
            let now = std::fs::read(weave.project().join("rwv.lock")).unwrap();
            assert_eq!(now, lock, "{what}");
        }
        assert_ne!(weave.pin(APP), app);
    }
}

#[test]
fn no_pin_is_taken_from_a_member_an_operation_is_stopped_in() {
    let weave = Weave::new();
    let lib = weave.member(LIB);
    commit_in(&lib, "one");
    let stopped = common::git()
        .args(["rebase", "-q", "--exec", "false", "HEAD~1"])
        .current_dir(&lib)
        .output()
        .unwrap();
    assert!(!stopped.status.success(), "the rebase stops");
    let pin = weave.pin(LIB);
    let said = weave.ends(&["lock"], 1);
    assert!(said.contains("rebase"), "{said}");
    assert_eq!(weave.pin(LIB), pin);
}

#[test]
fn no_lock_is_committed_while_the_project_is_being_searched() {
    let weave = Weave::new();
    let project = weave.project();
    commit_in(&project, "notes");
    git_in(&project, &["bisect", "start"]);
    git_in(&project, &["bisect", "bad"]);
    let tip = commit_in(&weave.member(LIB), "one");
    let said = weave.ends(&["lock", "--commit"], 1);
    assert!(said.contains("bisect"), "{said}");
    assert_ne!(weave.pin(LIB), tip, "refused before the first write");
}

#[test]
fn what_is_marked_for_commit_alone_is_kept_before_the_file_takes_its_place() {
    let weave = Weave::new();
    let project = weave.project();
    let manifest = project.join("rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, format!("# marked\n{text}")).unwrap();
    git_in(&project, &["add", "rwv.toml"]);
    std::fs::write(&manifest, format!("# after\n{text}")).unwrap();
    let said = weave.done(&["lock", "--commit"]);
    let kept = said
        .split("is kept as restore point ")
        .nth(1)
        .and_then(|said| said.split_whitespace().next())
        .unwrap_or_else(|| panic!("{said}"));
    let of_kept = format!("refs/rwv/backup/{kept}");
    let parents = git_in(&project, &["rev-list", "--parents", "-n1", &of_kept]);
    let has_it = |commit: &str| {
        let shown = common::git()
            .args(["show", &format!("{commit}:rwv.toml")])
            .current_dir(&project)
            .output()
            .unwrap();
        String::from_utf8_lossy(&shown.stdout).starts_with("# marked")
    };
    assert!(parents.split(' ').any(has_it), "{said}");
    let committed = git_in(&project, &["show", "HEAD:rwv.toml"]);
    assert!(committed.starts_with("# after"), "{committed}");

    commit_in(&weave.member(LIB), "one");
    weave.done(&["lock"]);
    git_in(&project, &["add", "rwv.lock"]);
    commit_in(&weave.member(LIB), "two");
    let said = weave.done(&["lock", "--commit"]);
    assert!(!said.contains("restore point"), "it was rwv's own: {said}");
}

#[test]
fn a_file_in_no_commit_is_named_among_those_left() {
    let weave = Weave::new();
    std::fs::write(weave.project().join("notes.md"), "mine\n").unwrap();
    commit_in(&weave.member(LIB), "one");
    let said = weave.done(&["lock", "--commit"]);
    assert!(said.contains("notes.md (untracked)"), "{said}");
}

/// A member the target doesn't list is pinned at what was checked out, and then
/// goes on: the landing records where it is.
#[test]
fn a_new_member_pinned_where_it_stood_lands_where_it_stands() {
    let weave = Weave::in_a_workweave();
    let (_, remote) = &weave.w.manifest_bares[0];
    let extra = weave.w._tmp.path().join("extra.git");
    git_in(
        weave.w._tmp.path(),
        &[
            "clone",
            "-q",
            "--bare",
            remote.to_str().unwrap(),
            extra.to_str().unwrap(),
        ],
    );
    let url = common::file_url(&extra);
    weave.done(&["member", "add", &url, "--role", "owned"]);
    let lock = std::fs::read_to_string(weave.project().join("rwv.lock")).unwrap();
    let lock: serde_json::Value = serde_json::from_str(&lock).unwrap();
    let mut members = lock["repositories"].as_object().unwrap().keys();
    let other = members
        .find(|path| ![APP, LIB].contains(&path.as_str()))
        .unwrap();
    let first = weave.head_of(other);
    let next = commit_in(&weave.member(other), "one");
    weave.done(&["lock", "--commit"]);
    git_in(weave.member(other), &["reset", "-q", "--hard", &first]);
    weave.done(&["member", "pin", other, "HEAD", "--commit"]);
    git_in(weave.member(other), &["merge", "-q", "--ff-only", &next]);
    let said = weave.done(&["land"]);
    assert!(said.contains("in place of the pin"), "{said}");
    let landed = weave.w.workspace.join("projects").join(PROJECT);
    let landed = git_in(landed, &["show", "HEAD:rwv.lock"]);
    assert_eq!(pin_in(&landed, other), next);
}

#[test]
fn a_pin_a_person_set_is_theirs_in_a_picked_commit_too() {
    let mut weave = Weave::new();
    weave.done(&["branch", "create", "side", "--declared"]);
    let lib = weave.member(LIB);
    commit_in(&lib, "one");
    let to = weave.head_of(LIB);
    commit_in(&lib, "two");
    weave.done(&["member", "pin", LIB, &to, "--commit"]);
    assert!(weave.recorded(LIB)[0].ends_with(" member pin"));
    weave.done(&["switch", "main"]);
    weave.done(&["workweave", "create", "--project", PROJECT, "w"]);
    let beside = weave.w.workspace.parent().unwrap().join(".workweaves");
    weave.at = beside.join(format!("{PROJECT}--w"));

    let said = weave.done(&["cherry-pick", "side"]);

    let recorded = weave.recorded(LIB);
    assert!(recorded[0].ends_with(" member pin"), "{recorded:?}: {said}");
    let picked = weave.committed_pin(LIB);
    commit_in(&weave.member(LIB), "three");
    let said = weave.ends(&["lock", "--commit"], 3);
    assert!(said.contains(NAMED), "{said}");
    assert_eq!(weave.committed_pin(LIB), picked);
}
