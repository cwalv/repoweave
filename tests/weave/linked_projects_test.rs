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
use repoweave::path_spelling::CanonicalPath;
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
        let out = common::rwv().args(args).current_dir(dir).output().unwrap();
        let text = [out.stdout, out.stderr].map(|text| String::from_utf8(text).unwrap());
        let code = out.status.code().unwrap();
        let at = self.top.display().to_string();
        let said = format!("$ {} {args:?} -> {code}\n{}", dir.display(), text.concat());
        let said = blanked(&said.replace(&at, "<top>").replace('\\', "/"));
        self.said.push_str(&said);
        (code, said)
    }

    fn does(&mut self, dir: &Path, args: &[&str]) {
        let (code, said) = self.runs(dir, args);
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
