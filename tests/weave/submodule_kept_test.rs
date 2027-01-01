//! A member whose entry says `recurse-submodules = false` goes to another commit, by
//! whichever verb moves it, and a submodule somebody filled in it stays where it is.

use std::path::{Path, PathBuf};

use super::submodule_standing_test::{upstream_lib, ONE};
use super::submodule_update_test::{git, init_repo, rwv, weave, Weave};
use crate::common;

struct Filled {
    weave: Weave,
    member: String,
    app: PathBuf,
    /// The member's commits, each of which records another one of the submodule's.
    commits: [String; 3],
}

/// What a person does in the submodule, and what `git status` says there then.
type Does = (&'static str, fn(&Path));

const AT_WORK: [Does; 3] = [
    ("", |_| ()),
    ("M lib.txt", |one| {
        std::fs::write(one.join("lib.txt"), "a person's\n").unwrap();
    }),
    ("", |one| {
        git(one, &["switch", "-c", "own"]);
    }),
];

impl Filled {
    /// The primary at the first commit, and the later ones fetched.
    fn new() -> Self {
        let weave = weave();
        let (lib, upstream) = (upstream_lib(&weave), weave.upstream_app.clone());
        init_repo(&lib, &["lib.txt"]);
        let add = ["submodule", "add", &common::file_url(&lib), ONE];
        git(&upstream, &add);
        git(&upstream, &["commit", "-m", "add one"]);
        let member = weave.add();
        let app = weave.canonical(&member);
        let head = |dir: &Path| git(dir, &["rev-parse", "HEAD"]);
        let first = head(&upstream);
        let [second, third] = ["second", "third"].map(|text| {
            std::fs::write(lib.join("lib.txt"), text).unwrap();
            git(&lib, &["commit", "-a", "-m", text]);
            let one = upstream.join(ONE);
            git(&one, &["fetch", "origin"]);
            git(&one, &["checkout", "--detach", &head(&lib)]);
            git(&upstream, &["commit", "-a", "-m", text]);
            head(&upstream)
        });
        git(&app, &["fetch", "origin"]);
        git(&app.join(ONE), &["fetch", "origin"]);
        Self {
            weave,
            member,
            app,
            commits: [first, second, third],
        }
    }

    fn skipping() -> Self {
        let filled = Self::new();
        filled.weave.set_skip(&filled.member);
        filled
    }

    /// Has a commit of the project pin the member at its `n`th.
    fn pins(&self, n: usize) {
        let project = self.weave.project_dir();
        let lock = project.join("rwv.lock");
        let was = std::fs::read_to_string(&lock).unwrap();
        let is = self.commits.iter().fold(was.clone(), |lock, commit| {
            lock.replace(commit, &self.commits[n])
        });
        assert_ne!(is, was);
        // raw lock bytes: one pin of a lock that rwv wrote is another, and all else stays.
        std::fs::write(&lock, is).unwrap();
        git(&project, &["commit", "-m", "pin", "--", "rwv.lock"]);
    }

    /// Runs the verb, after which the member is at its `n`th commit and its submodule
    /// where it was.
    fn goes(&self, args: &[&str], n: usize) {
        let one = self.app.join(ONE);
        let stands = || {
            let on = git(&one, &["log", "-1", "--format=%H %D"]);
            (on, git(&one, &["status", "--porcelain"]))
        };
        let stood = stands();

        let said = rwv(&self.weave.primary, args);

        let at = git(&self.app, &["rev-parse", "HEAD"]);
        assert_eq!(at, self.commits[n], "{args:?}: {said}");
        assert_eq!(stands(), stood, "{args:?}: {said}");
        assert!(!said.contains("submodule"), "{args:?}: {said}");
    }
}

#[test]
fn updates_one_after_the_other_leave_a_submodule_that_its_member_does_not_recurse_into() {
    for (edits, does) in AT_WORK {
        let filled = Filled::new();
        let one = filled.app.join(ONE);
        does(&one);
        assert_eq!(git(&one, &["status", "--porcelain"]), edits);

        filled.weave.set_skip(&filled.member);
        filled.pins(1);
        filled.goes(&["update"], 1);
        filled.pins(2);
        filled.goes(&["update"], 2);
        filled.goes(&["update"], 2);
    }
}

#[test]
fn pulls_one_after_the_other_leave_a_submodule_that_its_member_does_not_recurse_into() {
    let filled = Filled::skipping();
    let project = filled.weave.project_dir();
    let remote = filled.weave.primary.with_file_name("project.git");
    git(&project, &["init", "--bare", remote.to_str().unwrap()]);
    git(
        &project,
        &["remote", "add", "origin", &common::file_url(&remote)],
    );
    git(&project, &["push", "-u", "origin", "main"]);
    for n in [1, 2] {
        filled.pins(n);
        git(&project, &["push", "origin", "main"]);
        git(&project, &["reset", "--hard", "HEAD~1"]);

        filled.goes(&["pull"], n);
    }
}

#[test]
fn a_pin_and_switches_there_and_back_leave_a_submodule_that_its_member_does_not_recurse_into() {
    for (_, does) in AT_WORK {
        let filled = Filled::skipping();
        does(&filled.app.join(ONE));
        let pin = ["member", "pin", &filled.member, &filled.commits[1]];

        filled.goes(&[&pin[..], &["--commit"]].concat(), 1);
        filled.goes(&["branch", "create", "old", "--at", "HEAD~1"], 0);
        filled.goes(&["switch", "main"], 1);
        filled.goes(&["switch", "old"], 0);
    }
}

#[test]
fn a_restored_checkout_leaves_a_submodule_that_its_member_does_not_recurse_into() {
    let filled = Filled::skipping();
    let (at, app) = (&filled.commits[1], &filled.app);
    let tree = format!("{at}^{{tree}}");
    let state = git(app, &["commit-tree", &tree, "-p", at, "-m", "state"]);
    let name = format!("HEAD/{}", &state[..12]);
    git(
        app,
        &["update-ref", &format!("refs/rwv/backup/{name}"), &state],
    );
    let restore = ["restore-point", "restore", &filled.member, &name, "--whole"];

    filled.goes(&restore, 1);
}
