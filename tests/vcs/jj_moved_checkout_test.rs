//! A `jj` command run in one checkout moves another's branch: a verb that only
//! reads, `rwv push --dry-run` among them, names the move there and writes
//! nothing, and the next verb that writes finds that checkout on its branch, at
//! the new commit.

use crate::common;
use crate::common::jj_command::{colocate, commit_at, jj, rebase};
use crate::common::pause::Paused;
use crate::common::unchanged::{assert_same, assert_unchanged, everything};
use jj_lib::op_store::RefTarget;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(super) const APP: &str = "github/acme/app";

pub(super) struct Moved {
    pub(super) weave: common::PushWorkspace,
    pub(super) seat: PathBuf,
    pub(super) app: PathBuf,
    branch: String,
    from: String,
    ahead: String,
}

/// The workweave `seat`, whose member is one commit on its branch, `two`, and
/// the primary's checkout one commit further on `main`, `ahead`, with the
/// store jj's too.
pub(super) fn seat() -> Moved {
    let weave = common::build_verbatim_workspace("proj", &[(APP, "owned")], Some("linear"));
    common::cli::succeed(
        &["workweave", "create", "--project", "proj", "seat"],
        &weave.workspace,
    );
    let seat = weave
        .workspace
        .parent()
        .unwrap()
        .join(".workweaves/proj--seat");
    let (home, app) = (weave.workspace.join(APP), seat.join(APP));
    let branch = common::git_in(&app, &["branch", "--show-current"]);
    std::fs::write(app.join("two.txt"), "two\n").unwrap();
    std::fs::write(app.join("edited.txt"), "committed\n").unwrap();
    common::git_in(&app, &["add", "."]);
    common::git_in(&app, &["commit", "-q", "-m", "two"]);
    std::fs::write(home.join("ahead.txt"), "ahead\n").unwrap();
    common::git_in(&home, &["add", "."]);
    common::git_in(&home, &["commit", "-q", "-m", "ahead"]);
    common::cli::succeed(&["lock", "--commit"], &weave.workspace);
    if !home.join(".jj").exists() {
        colocate(&home);
    }
    jj(&home, |_| {});
    Moved {
        from: common::git_in(&app, &["rev-parse", "HEAD"]),
        ahead: common::git_in(&home, &["rev-parse", "HEAD"]),
        weave,
        seat,
        app,
        branch,
    }
}

impl Moved {
    /// `jj rebase`, run in the primary's checkout, of the workweave's commit
    /// onto `ahead`.
    fn rebased(self) -> Self {
        rebase(&self.weave.workspace.join(APP), &self.from, &self.ahead);
        self
    }

    fn moved(&self) -> String {
        let to = common::git_in(
            &self.app,
            &["rev-parse", &format!("refs/heads/{}", self.branch)],
        );
        format!(
            "its branch moved without its files from {}, where they stand, to {}",
            &self.from[..12],
            &to[..12]
        )
    }

    /// `rwv lock`, killed at `step` of its write in `checkout`, and the note
    /// of that write.
    fn lock_killed(&self, checkout: &Path, step: &str) -> PathBuf {
        let root = self.weave.workspace.parent().unwrap();
        let mut lock = common::rwv_std();
        lock.args(["lock"])
            .current_dir(&self.seat)
            .env("RWV_TEST_PAUSE_IN", checkout);
        let held = Paused::spawn(lock, step, &root.join("hold"));
        held.unwrap_or_else(|e| panic!("{e}")).kill();
        let note = PathBuf::from(common::git_in(
            checkout,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        ))
        .join("rwv-store-writing");
        assert!(note.exists(), "{step}");
        note
    }

    fn assert_followed(&self, said: &str) {
        let on = common::git_in(&self.app, &["symbolic-ref", "HEAD"]);
        assert_eq!(on, format!("refs/heads/{}", self.branch), "{said}");
        let parent = common::git_in(&self.app, &["rev-parse", "HEAD~1"]);
        assert_eq!(parent, self.ahead, "{said}");
        assert!(self.app.join("ahead.txt").exists(), "{said}");
    }
}

/// A verb that reads the moved checkout names the move; one that never opens
/// it has nothing to say of it.
#[test]
fn each_verb_that_only_reads_writes_nothing_and_names_the_move_where_it_reads_the_checkout() {
    let m = seat().rebased();
    std::fs::write(m.app.join("edited.txt"), "edited\n").unwrap();
    common::git_in(
        &m.app,
        &[
            "update-ref",
            &format!("refs/rwv/backup/main/{}", &m.ahead[..12]),
            &m.ahead,
        ],
    );
    let kept = format!("main/{}", &m.ahead[..12]);
    let root = m.weave.workspace.parent().unwrap();
    let before = everything(root);

    let moved = m.moved();
    let stale = "working tree stale";
    let verbs: &[(&[&str], Option<&str>)] = &[
        (&["status"], Some(&moved)),
        (&["status", "--json"], Some(&moved)),
        (&["log"], Some(&moved)),
        (&["log", "--json"], Some(&moved)),
        (&["doctor", "--locked"], Some(&moved)),
        (&["branch", "list"], None),
        (&["branch", "list", "--json"], None),
        (&["restore-point", "list"], None),
        (&["restore-point", "show", APP, &kept], Some(&moved)),
        (&["workweave", "list"], None),
        (&["doctor"], Some(stale)),
        (&["doctor", "--all"], Some(stale)),
        (&["doctor", "--json"], Some("working-tree-drift")),
        (&["prime"], None),
        (&["resolve"], None),
        (&["explain", "status"], None),
        (&["completions", "zsh"], None),
        (&[], None),
    ];
    for (args, names) in verbs {
        let out = common::cli::run(args, &m.seat);
        let said = format!("rwv {args:?}: {}", common::cli::describe(&out));
        assert_unchanged(&before, root, &said);
        if let Some(names) = names {
            assert!(said.contains(names), "{said}");
        }
    }
}

#[test]
fn status_counts_the_edits_of_a_checkout_jj_moved_and_not_the_moves_files() {
    let m = seat().rebased();
    std::fs::write(m.app.join("edited.txt"), "edited\n").unwrap();

    let out = common::cli::succeed(&["status", "--json"], &m.seat);

    let said = common::cli::describe(&out);
    let status: Value = serde_json::from_slice(&out.stdout).unwrap();
    let repos = status["repos"].as_array().unwrap();
    let row = repos.iter().find(|r| r["path"] == APP).unwrap();
    assert_eq!(row["branch"], m.branch, "{said}");
    assert_eq!(
        row["edits"],
        serde_json::json!({"changed": 1, "marked_for_commit": 0, "unresolved": 0, "untracked": 0}),
        "{said}"
    );
    assert_eq!(status["holds"][0]["state"], "moved", "{said}");
    let judged = status["judged"].as_array().unwrap();
    assert!(judged.iter().all(|line| line["axis"] != "edits"), "{said}");
}

#[test]
fn lock_follows_a_move_jj_made_with_the_edits_there() {
    let m = seat().rebased();
    std::fs::write(m.app.join("edited.txt"), "edited\n").unwrap();

    let out = common::cli::succeed(&["lock", "--dirty"], &m.seat);

    let said = common::cli::describe(&out);
    m.assert_followed(&said);
    let edited = std::fs::read_to_string(m.app.join("edited.txt")).unwrap();
    assert_eq!(edited, "edited\n");
    let lock = std::fs::read_to_string(m.seat.join("projects/proj/rwv.lock")).unwrap();
    let head = common::git_in(&m.app, &["rev-parse", "HEAD"]);
    assert!(lock.contains(&head), "{lock}\n{said}");
}

#[test]
fn a_file_in_the_way_of_a_move_jj_made_is_named_until_it_is_moved() {
    let m = seat().rebased();
    let in_the_way = m.app.join("ahead.txt");
    std::fs::write(&in_the_way, "mine\n").unwrap();

    for args in [
        &["status"][..],
        &["doctor"],
        &["doctor", "--fix"],
        &["lock"],
    ] {
        let out = common::cli::run(args, &m.seat);
        let said = format!("rwv {args:?}: {}", common::cli::describe(&out));
        assert!(said.contains("ahead.txt"), "{said}");
        assert!(said.to_lowercase().contains("move"), "{said}");
        assert!(!said.contains("brings them along"), "{said}");
        assert!(!said.contains("[fixed] core: drift"), "{said}");
        let stands = std::fs::read_to_string(&in_the_way).unwrap();
        assert_eq!(stands, "mine\n", "{said}");
        let note = m.weave.workspace.join(APP).join(".git/rwv-store-writing");
        assert!(!note.exists(), "a refused write is left to finish: {said}");
    }

    std::fs::remove_file(&in_the_way).unwrap();
    let out = common::cli::succeed(&["lock"], &m.seat);
    m.assert_followed(&common::cli::describe(&out));
}

#[test]
fn land_follows_a_move_jj_made() {
    let m = seat().rebased();

    let out = common::cli::succeed(&["land"], &m.seat);

    let said = common::cli::describe(&out);
    m.assert_followed(&said);
    let main = common::git_in(&m.app, &["rev-parse", "refs/heads/main"]);
    assert_eq!(
        main,
        common::git_in(&m.app, &["rev-parse", "HEAD"]),
        "{said}"
    );
}

/// The write that follows the move, killed before and after the step from which
/// it is finished: every verb that only reads leaves it, the ones that read the
/// checkout name it, and `rwv lock` settles it and follows.
#[test]
fn verbs_that_only_read_name_a_write_a_kill_cut_short_and_lock_settles_it() {
    for (step, comes) in [
        ("store-noted", "puts it back"),
        ("store-index", "puts it back"),
        ("store-marked", "finishes it"),
        ("store-refs", "finishes it"),
    ] {
        let m = seat().rebased();
        let root = m.weave.workspace.parent().unwrap();
        let note = m.lock_killed(&m.app, step);
        let before = everything(root);

        for (args, names_it) in [
            (&["status"][..], "write was cut short there"),
            (&["doctor"], "write was cut short there"),
            (&["log"], comes),
            (&["branch", "list"], ""),
            (&["restore-point", "list"], ""),
            (&["workweave", "list"], ""),
            (&["prime"], ""),
        ] {
            let out = common::cli::run(args, &m.seat);
            let said = format!("rwv {args:?} at {step}: {}", common::cli::describe(&out));
            assert_unchanged(&before, root, &said);
            assert!(said.contains(names_it), "{said}");
            for drift in ["recorded state stale", "working tree stale"] {
                assert!(!said.contains(drift), "{said}");
            }
        }

        let out = common::cli::succeed(&["lock"], &m.seat);
        m.assert_followed(&format!("{step}: {}", common::cli::describe(&out)));
        assert!(!note.exists(), "{step}");
    }
}

#[test]
fn verbs_that_only_read_make_no_jj_store_and_take_no_lock() {
    let weave = common::build_workspace("proj", &[("github/acme/app", "owned")]);
    let app = weave.workspace.join("github/acme/app");
    let projects = weave.workspace.join("projects/proj");
    for repo in [&app, &projects] {
        let _ = std::fs::remove_dir_all(repo.join(".jj"));
    }
    std::fs::write(app.join("edited.txt"), "edited\n").unwrap();
    let root = weave.workspace.parent().unwrap();
    let before = everything(root);
    for args in [
        &["status"][..],
        &["log"],
        &["doctor"],
        &["branch", "list"],
        &["restore-point", "list"],
        &["workweave", "list"],
    ] {
        let out = common::cli::run(args, &weave.workspace);
        let said = format!("rwv {args:?}: {}", common::cli::describe(&out));
        assert_unchanged(&before, root, &said);
        assert!(!said.contains("only reads"), "{said}");
    }
}

/// What a fetch leaves behind it: objects, the remote-tracking refs with
/// their logs, and the note of what it fetched.
fn fetched(path: &Path) -> bool {
    let path = path.to_string_lossy().replace('\\', "/");
    [
        "/objects/",
        "/refs/remotes/",
        "/logs/refs/remotes/",
        "/FETCH_HEAD",
    ]
    .iter()
    .any(|part| path.contains(part))
}

/// [`everything`] under `root` but what a fetch writes.
fn all_but_the_fetch(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = everything(root);
    found.retain(|path, _| !fetched(path));
    found
}

/// The workweave of [`seat`] on the weave branch `x`, with a commit beyond
/// `x`'s own on the member's branch `three`, and one on the member's remote
/// that this clone has not fetched.
struct Publishing {
    m: Moved,
    project: PathBuf,
    three: String,
    theirs: String,
}

/// `jj bookmark set <branch> -r <to>`, run in the checkout at `dir`.
fn set_bookmark(dir: &Path, branch: &str, to: &str) {
    jj(dir, |repo| {
        let to = commit_at(repo, to).id().clone();
        repo.set_local_bookmark_target(branch.as_ref(), RefTarget::normal(to));
    });
}

fn commit_beside(dir: &Path, on: &str, name: &str, write: impl FnOnce()) -> String {
    common::git_in(dir, &["switch", "-q", "-c", name, on]);
    write();
    common::git_in(dir, &["add", "."]);
    common::git_in(dir, &["commit", "-q", "-m", name]);
    let made = common::git_in(dir, &["rev-parse", "HEAD"]);
    common::git_in(dir, &["switch", "-q", "main"]);
    made
}

fn publishing() -> Publishing {
    let mut m = seat();
    for args in [&["lock", "--commit"][..], &["branch", "rename", "x"]] {
        common::cli::succeed(args, &m.seat);
    }
    m.branch = common::git_in(&m.app, &["branch", "--show-current"]);
    let home = m.weave.workspace.join(APP);
    let three = commit_beside(&home, &m.from, "three", || {
        std::fs::write(home.join("three.txt"), "three\n").unwrap();
    });
    let bare = &m.weave.manifest_bares[0].1;
    let main = common::git_in(bare, &["rev-parse", "main"]);
    let tree = common::git_in(bare, &["rev-parse", "main^{tree}"]);
    let theirs = common::git_in(bare, &["commit-tree", &tree, "-p", &main, "-m", "theirs"]);
    common::git_in(bare, &["update-ref", "refs/heads/theirs", &theirs]);
    Publishing {
        project: m.seat.join("projects/proj"),
        m,
        three,
        theirs,
    }
}

impl Publishing {
    fn pin_three(&self, project: &Path) {
        let url = common::file_url(&self.m.weave.manifest_bares[0].1);
        common::fixture_lock(project, &[(APP, &url, &self.three)]);
    }

    /// `three` pinned, and `x` put on it by a jj command run in the primary's
    /// checkout of the member.
    fn with_the_member_moved(self) -> Self {
        self.pin_three(&self.project);
        common::git_in(&self.project, &["commit", "-q", "-a", "-m", "pin three"]);
        let home = self.m.weave.workspace.join(APP);
        set_bookmark(&home, &self.m.branch, &self.three);
        self
    }

    /// The member on `three`, and the project's `x` put on the commit that
    /// pins it by a jj command run in the primary's checkout of the project.
    /// The commit `x` was on, and that one.
    fn with_the_project_moved(self) -> (Self, String, String) {
        common::git_in(&self.m.app, &["merge", "-q", "--ff-only", "three"]);
        let from = common::git_in(&self.project, &["rev-parse", "HEAD"]);
        let home = self.m.weave.workspace.join("projects/proj");
        let to = commit_beside(&home, "x", "next", || self.pin_three(&home));
        if !home.join(".jj").exists() {
            colocate(&home);
        }
        jj(&home, |_| {});
        set_bookmark(&home, "x", &to);
        (self, from, to)
    }

    fn dry_run_then_push(&self, waits: &str) {
        let root = self.m.weave.workspace.parent().unwrap();
        let before = all_but_the_fetch(root);

        let out = common::cli::run(&["push", "--dry-run"], &self.m.seat);

        let said = common::cli::describe(&out);
        assert_same(&before, &all_but_the_fetch(root), &said);
        assert!(out.status.success(), "{said}");
        assert_eq!(said.matches(waits).count(), 1, "{said}");
        for would in [
            format!("{APP}: would push {} -> origin", self.m.branch),
            "projects/proj: would push x -> origin (last)".to_owned(),
        ] {
            assert!(said.contains(&would), "{said}");
        }
        assert!(!said.contains("uncommitted"), "{said}");
        let copy = common::git_in(&self.m.app, &["rev-parse", "refs/remotes/origin/theirs"]);
        assert_eq!(copy, self.theirs, "{said}");

        let out = common::cli::succeed(&["push"], &self.m.seat);

        let said = common::cli::describe(&out);
        for (checkout, branch, bare) in [
            (
                &self.m.app,
                &*self.m.branch,
                &self.m.weave.manifest_bares[0].1,
            ),
            (&self.project, "x", &self.m.weave.project_bare),
        ] {
            let on = common::git_in(checkout, &["symbolic-ref", "HEAD"]);
            assert_eq!(on, format!("refs/heads/{branch}"), "{said}");
            let edits = common::git_in(checkout, &["status", "--porcelain"]);
            assert_eq!(edits, "", "{said}");
            let published = common::git_in(bare, &["rev-parse", branch]);
            let stands_on = common::git_in(checkout, &["rev-parse", "HEAD"]);
            assert_eq!(published, stands_on, "{said}");
        }
        assert!(self.m.app.join("three.txt").exists(), "{said}");
        let lock = std::fs::read_to_string(self.project.join("rwv.lock")).unwrap();
        assert!(lock.contains(&self.three), "{lock}\n{said}");
    }
}

#[test]
fn a_dry_run_of_a_push_leaves_a_member_jj_moved_and_names_the_move_the_push_follows() {
    let p = publishing().with_the_member_moved();
    p.dry_run_then_push(&p.m.moved());
}

#[test]
fn a_dry_run_of_a_push_leaves_a_project_repo_jj_moved_and_plans_from_where_it_moved_to() {
    let (p, from, to) = publishing().with_the_project_moved();
    p.dry_run_then_push(&format!(
        "its branch moved without its files from {}, where they stand, to {}",
        &from[..12],
        &to[..12]
    ));
}

/// Killed before and after the step from which the push finishes the write.
#[test]
fn a_dry_run_of_a_push_leaves_a_members_write_a_kill_cut_short_for_the_push_to_settle() {
    for step in ["store-files", "store-marked"] {
        let p = publishing().with_the_member_moved();
        let note = p.m.lock_killed(&p.m.app, step);

        p.dry_run_then_push("an rwv write was cut short there");

        assert!(!note.exists(), "{step}");
    }
}

/// Killed with the refs written and HEAD not yet on its branch again.
#[test]
fn a_dry_run_of_a_push_leaves_a_project_repos_write_a_kill_cut_short_for_the_push_to_finish() {
    let (p, _, _) = publishing().with_the_project_moved();
    let note = p.m.lock_killed(&p.project, "store-refs");

    p.dry_run_then_push("an rwv write was cut short there");

    assert!(!note.exists());
}
