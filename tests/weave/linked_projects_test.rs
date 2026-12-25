//! A primary whose `projects/` or `projects/<project>` is a link, as where a
//! person keeps the project repo on another disk, answers each verb as a
//! plain weave does.
//!
//! The project clone's checkout is registered by the path the link leads to.
//! That path names the folder above the real `projects/` as the workspace, or
//! names none, so a verb that reads the workspace off it writes to, or misses,
//! the wrong one. Each case below runs in the plain weave too, and compares
//! all that was said.

use crate::common::{self, git_in};

use repoweave::manifest::ProjectName;
use repoweave::path_spelling::{wire_path, CanonicalPath};
use repoweave::workspace::WorkweaveMarker;
use std::path::{Path, PathBuf};

const LIB: &str = "local/acme/lib";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Layout {
    Plain,
    ProjectLinked,
    ProjectsLinked,
}

const LINKED: [Layout; 2] = [Layout::ProjectLinked, Layout::ProjectsLinked];

/// How an invocation says where it stands.
#[derive(Debug, Clone, Copy)]
enum Standing {
    /// The shell went there: the system knows the directory, and `PWD` the
    /// words it was reached by.
    Shell,
    DashC,
}

struct Weave {
    _tmp: tempfile::TempDir,
    top: PathBuf,
    said: String,
}

fn link(to: &Path, at: &Path) {
    repoweave::symlink::create(to, at, repoweave::symlink::LinkTarget::Directory).unwrap();
}

fn commit(dir: &Path, file: &str, text: &str) {
    std::fs::write(dir.join(file), text).unwrap();
    git_in(dir, &["add", file]);
    git_in(dir, &["commit", "-qm", &format!("{file} {text}")]);
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// What was said, without the line that says how it was asked.
fn answer((code, said): (i32, String)) -> (i32, String) {
    (code, said.split_once('\n').unwrap().1.to_owned())
}

/// `text` with each commit id and each number blanked, which differ from one
/// weave to the next.
fn blanked(text: &str) -> String {
    let word = |word: &str| {
        let id = word.len() >= 7 && word.chars().all(|c| c.is_ascii_hexdigit());
        match id && word.chars().any(|c| c.is_ascii_digit()) {
            true => "<id>".to_owned(),
            false => word.replace(|c: char| c.is_ascii_digit(), "#"),
        }
    };
    let mut out = String::new();
    let mut held = String::new();
    for c in text.chars().chain(['\n']) {
        if c.is_ascii_alphanumeric() {
            held.push(c);
        } else {
            out.push_str(&word(&held));
            out.push(c);
            held.clear();
        }
    }
    out
}

impl Weave {
    fn new(layout: Layout) -> Self {
        let tmp = common::tempdir().unwrap();
        let top = tmp.path().to_path_buf();
        let mut weave = Weave {
            _tmp: tmp,
            top,
            said: String::new(),
        };
        let (root, disk) = (weave.root(), weave.disk());
        std::fs::create_dir_all(weave.top.join("remotes/acme")).unwrap();
        common::init_bare_repo_with_commit(&weave.top.join("remotes/acme/lib.git"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&disk).unwrap();
        if layout == Layout::ProjectsLinked {
            std::fs::create_dir(disk.join("projects")).unwrap();
            link(&disk.join("projects"), &root.join("projects"));
        } else {
            std::fs::create_dir(root.join("projects")).unwrap();
        }
        let url = common::file_url(weave.top.join("remotes/acme/lib.git"));
        weave.does(&root, &["init", "--history", "linear", "p"]);
        weave.does(&root, &["member", "add", &url, "--role", "owned"]);
        if layout == Layout::ProjectLinked {
            std::fs::rename(root.join("projects/p"), disk.join("p")).unwrap();
            link(&disk.join("p"), &root.join("projects/p"));
        }
        weave.does(&root, &["lock", "--commit"]);
        weave
    }

    fn root(&self) -> PathBuf {
        self.top.join("weave")
    }

    fn disk(&self) -> PathBuf {
        self.top.join("disk")
    }

    fn project(&self) -> PathBuf {
        self.root().join("projects/p")
    }

    fn seat(&self, name: &str) -> PathBuf {
        self.top.join(".workweaves").join(format!("p--{name}"))
    }

    fn create(&mut self, name: &str) -> PathBuf {
        let args = ["workweave", "create", name, "--project", "p"];
        self.does(&self.root(), &args);
        self.seat(name)
    }

    /// Commit `file` on the project's `main`, which no workspace has checked
    /// out.
    fn moves_main(&self, file: &str) {
        let (project, main) = (self.project(), self.top.join("main"));
        let at = main.to_str().unwrap();
        git_in(&project, &["worktree", "add", "-q", at, "main"]);
        commit(&main, file, "main");
        git_in(&project, &["worktree", "remove", at]);
    }

    /// Run `rwv <args>` in `dir`, keep what it said, and return it with the
    /// exit code.
    fn runs(&mut self, dir: &Path, args: &[&str]) -> (i32, String) {
        self.runs_under(dir, None, args)
    }

    /// [`Self::runs`] from a shell whose `PWD` says `pwd`.
    fn runs_under(&mut self, dir: &Path, pwd: Option<&Path>, args: &[&str]) -> (i32, String) {
        let mut rwv = common::rwv();
        rwv.args(args).current_dir(dir);
        if let Some(pwd) = pwd {
            rwv.env("PWD", pwd);
        }
        let out = rwv.output().unwrap();
        let text = [out.stdout, out.stderr].map(|text| String::from_utf8(text).unwrap());
        let code = out.status.code().unwrap();
        let said = format!("$ {} {args:?} -> {code}\n{}", dir.display(), text.concat());
        let said = blanked(&common::path_as(&said, &self.top, "<top>").replace('\\', "/"));
        self.said.push_str(&said);
        (code, said)
    }

    fn does(&mut self, dir: &Path, args: &[&str]) {
        let (code, said) = self.runs(dir, args);
        assert_eq!(code, 0, "{said}");
    }

    /// Run `rwv -C <dir> <args>` outside the weave.
    fn placed(&mut self, dir: &Path, args: &[&str]) -> (i32, String) {
        let placed = [&["-C", dir.to_str().unwrap()], args].concat();
        self.runs(&self.top.clone(), &placed)
    }

    /// Run `rwv <args>` as a person standing in `dir` does.
    fn standing(&mut self, by: Standing, dir: &Path, args: &[&str]) -> (i32, String) {
        match by {
            Standing::Shell => self.runs_under(dir, Some(dir), args),
            Standing::DashC => self.placed(dir, args),
        }
    }

    fn does_standing(&mut self, by: Standing, dir: &Path, args: &[&str]) {
        let (code, said) = self.standing(by, dir, args);
        assert_eq!(code, 0, "{said}");
    }

    fn assert_marked(&self, seat: &Path) {
        let marker = WorkweaveMarker::read(seat).unwrap().unwrap();
        assert_eq!(marker.primary(), &CanonicalPath::of(&self.root()));
    }

    /// Nothing but the project repo stands on the other disk.
    fn assert_kept_off_the_disk(&self, layout: Layout) {
        let held: &[&str] = match layout {
            Layout::Plain => &[],
            Layout::ProjectLinked => &["p"],
            Layout::ProjectsLinked => &["projects"],
        };
        assert_eq!(entries(&self.disk()), held, "{layout:?}");
    }
}

/// Run `case` in the plain weave, then in each linked one, and compare what
/// was said.
fn as_in_a_plain_weave(case: impl Fn(&mut Weave)) {
    let said = |layout| {
        let mut weave = Weave::new(layout);
        case(&mut weave);
        weave.assert_kept_off_the_disk(layout);
        std::mem::take(&mut weave.said)
    };
    let plain = said(Layout::Plain);
    for layout in LINKED {
        let linked = said(layout);
        assert!(
            linked == plain,
            "{layout:?} said\n{linked}\nwhere the plain weave said\n{plain}"
        );
    }
}

#[test]
fn a_whole_round_goes_as_in_a_plain_weave() {
    as_in_a_plain_weave(|w| {
        let root = w.root();
        let ww = w.create("ww");
        commit(&root.join(LIB), "a.txt", "primary");
        w.does(&root, &["lock", "--commit"]);
        commit(&ww.join(LIB), "b.txt", "workweave");
        for args in [
            &["status"][..],
            &["sync"],
            &["update"],
            &["lock", "--commit"],
            &["materialize"],
            &["land"],
        ] {
            w.does(&ww, args);
            w.assert_marked(&ww);
        }
        commit(&ww.join(LIB), "c.txt", "workweave");
        w.does(&root, &["doctor", "--fix"]);
        w.does(&ww, &["doctor", "--fix"]);
        w.does(&root, &["update"]);
        w.does(&ww, &["land", "--retire"]);
        assert!(!ww.exists());
        assert!(root.join(LIB).join("c.txt").exists());
        let xx = w.create("xx");
        w.does(&root, &["workweave", "list"]);
        w.does(&root, &["workweave", "delete", "xx"]);
        assert!(!xx.exists());
        w.does(&root, &["doctor", "--all"]);
    });
}

/// The primary on a feature with a workweave below it, its sync stopped on a
/// conflict in the project repo.
#[test]
fn the_primarys_own_verbs_and_its_stopped_sync_answer_as_in_a_plain_weave() {
    as_in_a_plain_weave(|w| {
        let (root, project) = (w.root(), w.project());
        commit(&project, "f", "base");
        w.does(&root, &["branch", "create", "feat"]);
        let below = w.create("below");
        w.does(&root, &["status"]);
        commit(&project, "f", "feature");
        w.moves_main("f");

        let (stopped, _) = w.runs(&root, &["sync"]);
        assert_ne!(stopped, 0);
        let (refused, said) = w.runs(&below, &["sync"]);
        assert_ne!(refused, 0, "{said}");
        assert!(said.contains("rwv explain op-in-progress"), "{said}");
        w.does(&root, &["abort"]);
        w.does(&below, &["sync"]);
    });
}

/// A branch that lands into a workweave's, checked out in the primary: a
/// recursive sync goes on into the primary, and a landing leaves the branch
/// where it stands.
#[test]
fn a_dependent_checked_out_in_the_primary_is_found_as_in_a_plain_weave() {
    as_in_a_plain_weave(|w| {
        let root = w.root();
        let ww = w.create("ww");
        w.does(&root, &["branch", "create", "feat", "--target", "p--ww"]);
        commit(&ww.join(LIB), "b.txt", "workweave");
        w.does(&ww, &["lock", "--commit"]);
        let (code, said) = w.runs(&ww, &["sync", "--recurse"]);
        assert_eq!(code, 0, "{said}");
        assert!(said.contains("syncing 'feat' at <top>/weave"), "{said}");
        assert!(root.join(LIB).join("b.txt").exists());
        w.moves_main("f");
        let (code, said) = w.runs(&ww, &["land"]);
        assert_eq!(code, 0, "{said}");
        assert!(said.contains("'feat' is left where it stands"), "{said}");
    });
}

/// A landing refused for a dependent in the middle of an operation offers a
/// choice that runs in the dependent's workspace, which is the primary.
#[test]
fn a_choice_that_runs_in_the_primary_names_it_as_in_a_plain_weave() {
    as_in_a_plain_weave(|w| {
        let (root, project) = (w.root(), w.project());
        let ww = w.create("ww");
        w.does(&root, &["branch", "create", "feat", "--target", "p--ww"]);
        commit(&project, "f", "feature");
        commit(&ww.join("projects/p"), "f", "workweave");
        let (stopped, said) = w.runs(&root, &["sync"]);
        assert_ne!(stopped, 0, "{said}");
        w.moves_main("g");
        let (code, said) = w.runs(&ww, &["land"]);
        assert_ne!(code, 0, "{said}");
        assert!(said.contains("rwv -C <top>/weave "), "{said}");
    });
}

#[test]
fn the_primarys_checkout_is_not_counted_among_the_other_workspaces() {
    for layout in [Layout::Plain, Layout::ProjectLinked, Layout::ProjectsLinked] {
        let mut weave = Weave::new(layout);
        let ww = weave.create("ww");
        let found = repoweave::workweave::linked_workspace_roots(
            &repoweave::views::Views::new(),
            &weave.root(),
            &ProjectName::new("p").unwrap(),
        );
        assert_eq!(
            found,
            [CanonicalPath::of(&ww).into_path_buf()],
            "{layout:?}"
        );
    }
}

/// A marker names the folder above the real `projects/`, as a release that
/// took the primary from the clone's path left it, or another weave: the next
/// verb puts the primary back. Where the index has lost the workweave too, a
/// marker naming a folder that keeps the clone is still put right.
#[test]
fn a_marker_naming_a_wrong_primary_is_put_right_by_the_next_verb() {
    for layout in [Layout::Plain, Layout::ProjectLinked, Layout::ProjectsLinked] {
        let mut weave = Weave::new(layout);
        let (root, ww) = (weave.root(), weave.create("ww"));
        let index = common::index_file_of(weave.project());
        let other = weave.top.join("other");
        std::fs::create_dir_all(other.join("projects")).unwrap();
        let above = weave.disk();
        let mut cases = vec![(other, true)];
        if layout == Layout::ProjectsLinked {
            cases.extend([(above.clone(), true), (above, false)]);
        }
        let right = WorkweaveMarker::read(&ww).unwrap().unwrap();
        for (wrong, listed) in cases {
            WorkweaveMarker::new(
                &wrong,
                right.project().clone(),
                right.name().clone(),
                right.parent().as_path(),
            )
            .write(&ww)
            .unwrap();
            if !listed {
                std::fs::remove_file(&index).unwrap();
            }
            weave.does(&ww, &["status"]);
            weave.assert_marked(&ww);
            assert!(index.exists());
        }
        weave.does(&root, &["workweave", "delete", "ww"]);
    }
}

/// Inside `projects/`, the project repo and a folder of it, by the words that
/// lead there through the link.
fn every_verb_inside_the_linked_folder_answers_as_in_a_plain_weave(by: Standing) {
    for inside in ["projects", "projects/p", "projects/p/notes"] {
        as_in_a_plain_weave(|w| {
            let (root, project) = (w.root(), w.project());
            std::fs::create_dir(project.join("notes")).unwrap();
            commit(&project, "notes/n", "base");
            w.does(&root, &["branch", "create", "feat"]);
            commit(&root.join(LIB), "b.txt", "primary");
            let dir = root.join(inside);
            w.does_standing(by, &dir, &["lock", "--commit"]);
            w.moves_main("f");
            for args in ["status", "sync", "update", "land", "doctor"] {
                w.does_standing(by, &dir, &[args]);
            }
        });
    }
}

#[test]
fn a_verb_run_from_a_shell_in_the_linked_folder_answers_as_in_a_plain_weave() {
    every_verb_inside_the_linked_folder_answers_as_in_a_plain_weave(Standing::Shell);
}

#[test]
fn a_verb_placed_in_the_linked_folder_answers_as_in_a_plain_weave() {
    every_verb_inside_the_linked_folder_answers_as_in_a_plain_weave(Standing::DashC);
}

#[test]
fn a_pwd_that_does_not_name_the_directory_changes_nothing() {
    for layout in [Layout::Plain, Layout::ProjectLinked, Layout::ProjectsLinked] {
        let mut weave = Weave::new(layout);
        let (root, project) = (weave.root(), weave.project());
        let other = weave.top.join("other");
        std::fs::create_dir_all(other.join("projects")).unwrap();
        for dir in [&root, &project, &weave.disk()] {
            let without = weave.runs(dir, &["status"]);
            for stale in [
                &other,
                &root.join(LIB),
                &weave.top.join("gone"),
                Path::new("weave/projects/p"),
                Path::new("."),
                Path::new(""),
            ] {
                let with = weave.runs_under(dir, Some(stale), &["status"]);
                assert_eq!(with, without, "{layout:?}, PWD={}", stale.display());
            }
        }
    }
}

/// A plain weave a person reaches through a link above it: what is printed and
/// what is recorded hold the path the link leads to.
#[test]
fn a_link_above_the_weave_is_in_nothing_said_or_recorded() {
    let said = |through_the_link: bool| {
        let mut w = Weave::new(Layout::Plain);
        let home = w.top.join("by-a-link");
        link(&w.top, &home);
        let pwd = |dir: &Path| {
            let typed = home.join(dir.strip_prefix(home.parent().unwrap()).unwrap());
            through_the_link.then_some(typed)
        };
        let (root, project, ww) = (w.root(), w.project(), w.seat("ww"));
        for (dir, args) in [
            (&root, &["workweave", "create", "ww", "--project", "p"][..]),
            (&root, &["resolve"]),
            (&project, &["status", "--json"]),
            (&project, &["workweave", "list"]),
            (&ww, &["resolve"]),
            (&ww, &["status", "--json"]),
            (&ww, &["sync"]),
            (&ww, &["land"]),
            (&root, &["doctor", "--all"]),
        ] {
            let (code, said) = w.runs_under(dir, pwd(dir).as_deref(), args);
            assert_eq!(code, 0, "{said}");
        }
        w.assert_marked(&ww);
        let marker = std::fs::read_to_string(ww.join(".rwv-workweave")).unwrap();
        let index = std::fs::read_to_string(common::index_file_of(project)).unwrap();
        assert!(!marker.contains("by-a-link"), "{marker}");
        assert!(!index.contains("by-a-link"), "{index}");
        [&w.said, &marker].map(|text| common::path_as(text, &w.top, "<top>"))
    };
    let (plain, linked) = (said(false), said(true));
    assert_eq!(linked, plain);
}

/// A link outside every weave, or within the weave it leads into, is the
/// folder it leads to.
#[test]
fn a_link_outside_a_weave_or_back_into_it_is_the_place_it_leads_to() {
    let mut weave = Weave::new(Layout::Plain);
    for to in [weave.root().join(LIB), weave.project()] {
        for at in [weave.top.join("shortcut"), weave.root().join("shortcut")] {
            link(&to, &at);
            for args in [&["status"][..], &["init", "q", "--history", "linear"]] {
                let as_led = answer(weave.runs(&to, args));
                let of_the_weave = as_led.1.contains("<top>/weave") || as_led.0 == 0;
                assert!(of_the_weave, "{}", as_led.1);
                let shell = answer(weave.runs_under(&to, Some(&at), args));
                assert_eq!(shell, as_led, "PWD={}", at.display());
                let placed = answer(weave.placed(&at, args));
                assert_eq!(placed, as_led, "-C {}", at.display());
            }
            repoweave::symlink::remove(&at).unwrap();
        }
    }
}

/// A link of the weave that leads into another weave: a verb acts on the one
/// the link stands in, by the shell and by `-C`, and says so.
#[test]
fn in_a_link_into_another_weave_a_verb_acts_on_the_one_the_link_stands_in() {
    let (mut here, other) = (Weave::new(Layout::Plain), Weave::new(Layout::Plain));
    let (root, project) = (here.root(), here.project());
    let at = root.join("local/acme/shared");
    link(&other.root().join(LIB), &at);
    commit(&root.join(LIB), "a.txt", "here");
    commit(&other.root().join(LIB), "a.txt", "there");
    let lock_there = std::fs::read(other.project().join("rwv.lock")).unwrap();
    for by in [Standing::Shell, Standing::DashC] {
        let lock_here = std::fs::read(project.join("rwv.lock")).unwrap();
        commit(&root.join(LIB), &format!("{by:?}"), "here");
        let (code, said) = here.standing(by, &at, &["lock", "--commit"]);
        assert_eq!(code, 0, "{said}");
        let there = blanked(&wire_path(&other.root()));
        let there = there.trim_end();
        let named = "target: workspace <top>/weave, whose link you are in, not ";
        assert!(said.contains(&format!("{named}{there} where")), "{said}");
        assert_ne!(lock_here, std::fs::read(project.join("rwv.lock")).unwrap());
    }
    let after = std::fs::read(other.project().join("rwv.lock")).unwrap();
    assert_eq!(lock_there, after);
}

/// Unix takes `..` after a link where the link leads; Windows takes it off the
/// path before it looks at any link.
#[test]
fn a_parent_step_after_a_link_is_taken_as_the_system_takes_it() {
    let (mut here, other) = (Weave::new(Layout::Plain), Weave::new(Layout::Plain));
    let at = here.root().join("shortcut");
    link(&other.root().join("projects/p"), &at);
    let there = match cfg!(windows) {
        true => "<top>/weave".to_owned(),
        false => blanked(&wire_path(&other.root())).trim_end().to_owned(),
    };
    for up in ["shortcut/..", "shortcut/../projects", "shortcut/../p"] {
        let up = here.root().join(up);
        let (code, said) = here.placed(&up, &["resolve"]);
        assert_eq!(code == 0, up.exists(), "{said}");
        let resolved = said.ends_with(&format!("{there}\n\n"));
        assert_eq!(resolved, up.exists(), "{said:?}");
    }
    let mut linked = Weave::new(Layout::ProjectLinked);
    let (code, said) = linked.placed(&linked.project().join(".."), &["resolve"]);
    let in_no_weave = said.contains("found above <top>/disk");
    assert_eq!((code != 0, in_no_weave), (cfg!(unix), cfg!(unix)), "{said}");
}

/// The place of the workweave `ww` holds a link to the workweave `vv`. Both
/// the shell and `-C` answer there as in `vv`'s own directory, but for a verb
/// that deletes where it is typed: no verb takes `vv` under `ww`'s name, and
/// `ww` keeps its record and its folder.
#[test]
fn in_a_workweave_replaced_by_a_link_to_another_a_verb_is_in_the_other() {
    let said = |by: Option<Standing>, last: &[&str]| {
        let mut w = Weave::new(Layout::Plain);
        let (ww, vv) = (w.create("ww"), w.create("vv"));
        let away = w.top.join("away");
        std::fs::rename(&ww, &away).unwrap();
        link(&vv, &ww);
        commit(&vv.join(LIB), "v.txt", "vv");
        let index = common::index_file_of(w.project());
        w.said.clear();
        for args in [&["resolve"][..], &["status"], &["sync"], last] {
            match by {
                Some(by) => w.standing(by, &ww, args),
                None => w.runs(&vv, args),
            };
        }
        let recorded = std::fs::read_to_string(index).unwrap();
        assert!(recorded.contains("p--ww"), "{recorded}");
        assert!(away.join(LIB).join(".git").exists());
        assert!(ww.symlink_metadata().unwrap().is_symlink());
        let said = std::mem::take(&mut w.said);
        let answers = said.lines().filter(|line| !line.starts_with("$ "));
        (answers.map(str::to_owned).collect::<Vec<_>>(), vv.exists())
    };
    for last in [
        &["land"][..],
        &["workweave", "delete", "ww"],
        &["workweave", "delete", "vv"],
    ] {
        let in_vv = said(None, last);
        for by in [Standing::Shell, Standing::DashC] {
            assert_eq!(said(Some(by), last), in_vv, "{by:?} {last:?}");
        }
    }
}
