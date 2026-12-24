//! A `jj` command run in one checkout moves another's branch: a verb that only
//! reads names the move there and writes nothing, and the next verb that
//! writes finds that checkout on its branch, at the new commit.

use crate::common;
use crate::common::jj_command::{colocate, jj, rebase};
use crate::common::pause::Paused;
use crate::common::unchanged::{assert_unchanged, everything};
use serde_json::Value;
use std::path::PathBuf;

const APP: &str = "github/acme/app";

struct Moved {
    weave: common::PushWorkspace,
    seat: PathBuf,
    app: PathBuf,
    branch: String,
    from: String,
    ahead: String,
}

/// The workweave `seat`, whose member is one commit on its branch, `two`, and
/// the primary's checkout one commit further on `main`, `ahead`, with the
/// store jj's too.
fn seat() -> Moved {
    let weave = common::build_workspace("proj", &[(APP, "owned")]);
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
        let mut lock = common::rwv_std();
        lock.args(["lock"])
            .current_dir(&m.seat)
            .env("RWV_TEST_PAUSE_IN", &m.app);
        let held = Paused::spawn(lock, step, &root.join("hold"));
        held.unwrap_or_else(|e| panic!("{e}")).kill();
        let note = PathBuf::from(common::git_in(
            &m.app,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        ))
        .join("rwv-store-writing");
        assert!(note.exists(), "{step}");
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
