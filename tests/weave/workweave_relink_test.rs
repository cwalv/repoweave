//! A workweave member checkout that git can no longer open, or that is gone,
//! is given back through what the canonical clone still holds for it: its
//! registration of the checkout, else the workweave's branch at its own tip,
//! else that branch created at the revision `rwv.lock` pins. Each test
//! follows the advice the tool prints and asserts the state it leaves: the
//! checkout opens, the branch tip did not move, the commits are reachable,
//! and doctor reports what it reported before the damage.

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::case_equivalence_test::filesystem_folds_case;
use crate::common;

const MEMBER: &str = "local/acme/alpha";
const BRANCH: &str = "demo--feat";

struct Weave {
    _tmp: tempfile::TempDir,
    primary: PathBuf,
    workweave: PathBuf,
}

impl Weave {
    /// A primary weave whose project `demo` holds one member, locked and
    /// committed, and a workweave `feat` of it.
    fn new() -> Self {
        let tmp = common::tempdir().unwrap();
        let primary = tmp.path().join("ws");
        std::fs::create_dir_all(primary.join("projects")).unwrap();
        let origin = common::under(tmp.path(), "origins/acme/alpha.git");
        std::fs::create_dir_all(origin.parent().unwrap()).unwrap();
        common::init_bare_repo_with_commit(&origin);
        rwv(&primary, &["init", "demo", "--history", "linear"]);
        rwv(&primary, &["member", "add", &common::file_url(&origin)]);
        rwv(&primary, &["lock"]);
        rwv(
            &primary,
            &["workweave", "create", "--project", "demo", "feat"],
        );
        let workweave = tmp.path().join(".workweaves").join(BRANCH);
        assert!(common::under(&workweave, MEMBER).join(".git").is_file());
        Self {
            _tmp: tmp,
            primary,
            workweave,
        }
    }

    fn checkout(&self) -> PathBuf {
        common::under(&self.workweave, MEMBER)
    }

    fn canonical(&self) -> PathBuf {
        common::under(&self.primary, MEMBER)
    }

    /// Commit on the workweave's branch, past the revision the lock pins.
    fn commit_unlanded(&self) -> String {
        let checkout = self.checkout();
        std::fs::write(checkout.join("unlanded"), "work\n").unwrap();
        common::git_in(&checkout, &["add", "unlanded"]);
        common::git_in(&checkout, &["commit", "--quiet", "-m", "unlanded"]);
        head(&checkout)
    }

    fn branch_tip(&self) -> String {
        common::git_in(
            self.canonical(),
            &["rev-parse", &format!("refs/heads/{BRANCH}")],
        )
        .trim()
        .to_owned()
    }
}

fn run(dir: &Path, args: &[&str]) -> Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

fn rwv(dir: &Path, args: &[&str]) -> Output {
    let out = run(dir, args);
    assert!(
        out.status.success(),
        "rwv {args:?} in {} failed:\n{}{}",
        dir.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

/// `rwv doctor --fix` in `dir`, whose exit status reports what it left
/// standing; a branch ahead of the lock leaves a stale-lock error by design,
/// so callers judge the state by [`findings`].
fn doctor_fix(dir: &Path) -> String {
    text(&run(dir, &["doctor", "--fix"]))
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn head(checkout: &Path) -> String {
    common::git_in(checkout, &["rev-parse", "HEAD"])
        .trim()
        .to_owned()
}

/// Every finding `rwv doctor --json` reports in `dir`, as `kind/sub-kind
/// path`, `--all` from the primary weave.
fn findings(dir: &Path, all: bool) -> Vec<String> {
    let mut args = vec!["doctor", "--json"];
    if all {
        args.push("--all");
    }
    let out = common::rwv().args(&args).current_dir(dir).output().unwrap();
    let json: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("doctor --json must parse ({e}):\n{}", text(&out)));
    let mut found: Vec<String> = json["violations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            let kind = v["kind"].as_str().unwrap_or_default();
            let path = v["path"].as_str().unwrap_or_default();
            match v["sub_kind"].as_str() {
                Some(sub) => format!("{kind}/{sub} {path}"),
                None => format!("{kind} {path}"),
            }
        })
        .collect();
    found.sort();
    found
}

/// The line `rwv doctor` prints in `dir` that contains `marker`.
fn advice(dir: &Path, args: &[&str], marker: &str) -> String {
    let out = common::rwv().args(args).current_dir(dir).output().unwrap();
    let report = text(&out);
    report
        .lines()
        .find(|l| l.contains(marker))
        .unwrap_or_else(|| panic!("no line naming `{marker}` from rwv {args:?}:\n{report}"))
        .to_owned()
}

fn assert_names(advice: &str, steps: &[&str]) {
    let slashed = |text: &str| text.replace('\\', "/");
    for step in steps {
        assert!(
            slashed(advice).contains(&slashed(step)),
            "the advice must name {step}: {advice}"
        );
    }
}

fn status(checkout: &Path) -> String {
    let out = common::git()
        .args(["status", "--porcelain", "--branch"])
        .current_dir(checkout)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git status must open the checkout: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn is_live_edit(finding: &str) -> bool {
    finding.starts_with("record-drift/") || finding.starts_with("working-tree-drift/")
}

// ---------------------------------------------------------------------------
// The canonical clone is deleted and cloned again: no registration and no
// branch survive, so the branch is created at the lock's revision.
// ---------------------------------------------------------------------------

#[test]
fn a_deleted_canonical_clone_is_restored_by_update_then_the_workweave_checkout_is_relinked() {
    let w = Weave::new();
    std::fs::remove_dir_all(w.canonical()).unwrap();

    for dir in [&w.primary, &w.workweave] {
        let found = findings(dir, dir == &w.primary);
        assert!(
            found.contains(&format!("missing-canonical-clone {MEMBER}")),
            "{found:?}"
        );
        assert!(
            !found.iter().any(|f| is_live_edit(f)),
            "a checkout git cannot open holds no edits doctor can see: {found:?}"
        );
    }
    let printed = advice(&w.primary, &["doctor", "--all"], "canonical clone for");
    assert_names(
        &printed,
        &[
            "`rwv update --project demo` at the primary weave",
            "`rwv doctor --all --fix` there",
        ],
    );

    rwv(&w.primary, &["update", "--project", "demo"]);
    let between = findings(&w.workweave, false);
    assert!(
        between.contains(&format!("workweave-drift/dangling-link {MEMBER}"))
            && !between
                .iter()
                .any(|f| is_live_edit(f) || f.starts_with("dangling-reference")),
        "between the steps the checkout is a dangling link, never live edits: {between:?}"
    );
    let fixed = doctor_fix(&w.primary);
    assert!(
        fixed.contains(&format!(
            "relinked the checkout of {MEMBER} in workweave {BRANCH}: on branch `{BRANCH}`, \
             created at"
        )),
        "--fix says the branch was created at the lock's revision: {fixed}"
    );

    assert!(status(&w.checkout()).starts_with(&format!("## {BRANCH}\n")));
    assert_eq!(head(&w.checkout()), w.branch_tip());
    assert_eq!(findings(&w.primary, true), Vec::<String>::new());
    assert_eq!(findings(&w.workweave, false), Vec::<String>::new());
}

#[test]
fn an_uncommitted_edit_survives_the_relink_onto_a_recreated_branch() {
    let w = Weave::new();
    let edited = w.checkout().join("README");
    let original = std::fs::read_to_string(&edited).unwrap_or_default();
    std::fs::write(&edited, format!("{original}edited\n")).unwrap();
    std::fs::remove_dir_all(w.canonical()).unwrap();

    rwv(&w.primary, &["update", "--project", "demo"]);
    doctor_fix(&w.primary);

    assert_eq!(
        std::fs::read_to_string(&edited).unwrap(),
        format!("{original}edited\n")
    );
    assert!(
        status(&w.checkout()).contains(" M README"),
        "the edit reads as an edit of the recreated branch"
    );
}

// ---------------------------------------------------------------------------
// The canonical clone still registers the checkout: only the link is
// rewritten, and HEAD, index, branch and files stand as they were.
// ---------------------------------------------------------------------------

#[test]
fn a_surviving_registration_is_relinked_keeping_head_index_and_branch() {
    let w = Weave::new();
    let unlanded = w.commit_unlanded();
    let checkout = w.checkout();
    std::fs::write(checkout.join("staged"), "staged\n").unwrap();
    common::git_in(&checkout, &["add", "staged"]);
    std::fs::write(checkout.join("unlanded"), "work\nedited\n").unwrap();
    let before = findings(&w.workweave, false);
    let link = checkout.join(".git");
    std::fs::write(&link, "gitdir: /nowhere/.git/worktrees/alpha\n").unwrap();

    let found = findings(&w.workweave, false);
    assert_eq!(
        found,
        vec![format!("workweave-drift/dangling-link {MEMBER}")]
    );
    let printed = advice(
        &w.workweave,
        &["doctor"],
        "checkout link to a missing VCS directory",
    );
    assert_names(&printed, &["`rwv doctor --fix`"]);

    let fixed = doctor_fix(&w.workweave);
    assert!(
        fixed.contains("brought back from the record the canonical clone kept of it"),
        "{fixed}"
    );

    assert_eq!(head(&checkout), unlanded);
    assert_eq!(w.branch_tip(), unlanded);
    let after = status(&checkout);
    assert!(after.contains("A  staged"), "the index survives: {after}");
    assert!(after.contains(" M unlanded"), "the edit survives: {after}");
    assert_eq!(findings(&w.workweave, false), before);
}

// ---------------------------------------------------------------------------
// The registration is gone and the workweave's branch survives, ahead of the
// lock: the checkout is attached to the branch where it stands, never reset
// to the revision the lock pins.
// ---------------------------------------------------------------------------

#[test]
fn a_surviving_branch_ahead_of_the_lock_is_attached_at_its_own_tip() {
    let w = Weave::new();
    let unlanded = w.commit_unlanded();
    let before = findings(&w.workweave, false);
    let checkout = w.checkout();
    let registration = common::git_in(&checkout, &["rev-parse", "--absolute-git-dir"]);
    std::fs::remove_dir_all(registration.trim()).unwrap();

    assert_eq!(
        findings(&w.workweave, false),
        vec![format!("workweave-drift/dangling-link {MEMBER}")]
    );
    let fixed = doctor_fix(&w.workweave);
    assert!(
        fixed.contains(&format!("attached to its branch `{BRANCH}` at its own tip")),
        "{fixed}"
    );

    assert_eq!(w.branch_tip(), unlanded, "the branch did not move");
    assert_eq!(head(&checkout), unlanded);
    assert_eq!(status(&checkout), format!("## {BRANCH}\n"));
    assert_eq!(findings(&w.workweave, false), before);
}

// ---------------------------------------------------------------------------
// The checkout directory is removed by hand. Its registration is stale and
// is dropped, and the branch is attached at its own tip — whether it moved
// past the revision rwv created it at or not.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Branch {
    Moved,
    Unmoved,
}

/// The workweave with its member checkout removed, the branch tip, and what
/// doctor reported before the removal.
fn removed_checkout(branch: Branch) -> (Weave, String, Vec<String>, Option<String>) {
    let w = Weave::new();
    let unlanded = (branch == Branch::Moved).then(|| w.commit_unlanded());
    let before = findings(&w.workweave, false);
    let tip = w.branch_tip();
    std::fs::remove_dir_all(w.checkout()).unwrap();
    (w, tip, before, unlanded)
}

fn assert_restored(w: &Weave, tip: &str, before: &[String], unlanded: Option<&str>) {
    assert_eq!(w.branch_tip(), tip, "the branch did not move");
    assert_eq!(head(&w.checkout()), tip);
    assert_eq!(status(&w.checkout()), format!("## {BRANCH}\n"));
    if let Some(commit) = unlanded {
        common::git_in(
            w.checkout(),
            &["cat-file", "-e", &format!("{commit}^{{commit}}")],
        );
    }
    assert_eq!(findings(&w.workweave, false), before);
}

/// `rwv log` names the missing checkout and the verb that names its repair,
/// and lists every other repo; that verb's advice, `rwv doctor --fix`,
/// restores the checkout.
fn follow_log(branch: Branch) {
    let (w, tip, before, unlanded) = removed_checkout(branch);
    let log = text(&rwv(&w.workweave, &["log", "--against", "main"]));
    assert_names(
        &log,
        &[
            "note: checkout missing at",
            "`rwv doctor` names the repair",
            "=== (project) ===",
        ],
    );

    let printed = advice(&w.workweave, &["doctor"], "missing checkout");
    assert_names(&printed, &["`rwv doctor --fix`"]);
    doctor_fix(&w.workweave);
    assert_restored(&w, &tip, &before, unlanded.as_deref());
}

#[test]
fn log_names_a_removed_checkout_whose_branch_moved_and_doctor_restores_it() {
    follow_log(Branch::Moved);
}

#[test]
fn log_names_a_removed_checkout_whose_branch_did_not_move_and_doctor_restores_it() {
    follow_log(Branch::Unmoved);
}

fn follow_doctor_fix(branch: Branch) {
    let (w, tip, before, unlanded) = removed_checkout(branch);
    let printed = advice(&w.workweave, &["doctor"], "missing checkout");
    assert_names(&printed, &["`rwv doctor --fix`"]);
    doctor_fix(&w.workweave);
    assert_restored(&w, &tip, &before, unlanded.as_deref());
}

#[test]
fn doctor_fix_restores_a_removed_checkout_whose_branch_moved() {
    follow_doctor_fix(Branch::Moved);
}

#[test]
fn doctor_fix_restores_a_removed_checkout_whose_branch_did_not_move() {
    follow_doctor_fix(Branch::Unmoved);
}

// ---------------------------------------------------------------------------
// What only the canonical clone's record of a gone checkout holds comes back.
// ---------------------------------------------------------------------------

/// What a person reads of a checkout: its commit, its branch, what is marked
/// for the next commit.
fn stands(checkout: &Path) -> (String, String) {
    (head(checkout), status(checkout))
}

fn stage(checkout: &Path, file: &str, text: &str) {
    std::fs::write(checkout.join(file), text).unwrap();
    common::git_in(checkout, &["add", file]);
}

/// Prepare a weave, delete its member checkout by hand, let `after` change
/// what stands, and check what `rwv update`, and in a weave of its own
/// `rwv doctor --fix`, leave there.
fn brought_back(prepare: impl Fn(&Weave), after: impl Fn(&Weave), check: impl Fn(&Weave, &str)) {
    for verb in [&["update"][..], &["doctor", "--fix"]] {
        let w = Weave::new();
        prepare(&w);
        std::fs::remove_dir_all(w.checkout()).unwrap();
        after(&w);
        check(&w, &text(&run(&w.workweave, verb)));
    }
}

#[test]
fn what_was_staged_in_a_deleted_checkout_comes_back() {
    let left_by_a_kill = |w: &Weave| w.checkout().with_file_name(".alpha.rwv-relink");
    brought_back(
        |w| stage(&w.checkout(), "new", "staged\n"),
        |w| {
            std::fs::create_dir(left_by_a_kill(w)).unwrap();
            std::fs::write(left_by_a_kill(w).join("new"), "half").unwrap();
        },
        |w, said| {
            assert!(said.contains("brought back from the record"), "{said}");
            assert_eq!(status(&w.checkout()), format!("## {BRANCH}\nA  new\n"));
            assert_eq!(
                common::read_normalized(w.checkout().join("new")),
                "staged\n"
            );
            assert!(!left_by_a_kill(w).exists());
        },
    );
}

/// Files committed with LF are written back with CRLF, another size than the
/// index has of them.
#[test]
fn a_checkout_brought_back_with_other_line_endings_reads_as_it_did() {
    for is_split in [false, true] {
        reads_as_it_did_with_other_line_endings(is_split);
    }
}

fn reads_as_it_did_with_other_line_endings(is_split: bool) {
    let was = std::cell::RefCell::new(String::new());
    brought_back(
        |w| {
            let at = w.checkout();
            common::LineEndings::Converted.pin(&at);
            if is_split {
                common::git_in(&at, &["config", "core.splitIndex", "true"]);
            }
            std::fs::create_dir(at.join("sub")).unwrap();
            for file in ["keep", "mod", "del", "skipped", "sub/a", "sub/b"] {
                stage(&at, file, "one\ntwo\n");
            }
            stage(&at, "sub/.gitattributes", "a eol=crlf\nb eol=lf\n");
            common::git_in(&at, &["commit", "--quiet", "-m", "files"]);
            stage(&at, "mod", "three\n");
            stage(&at, "add", "four\n");
            common::git_in(&at, &["rm", "--quiet", "del"]);
            std::fs::write(at.join("intended"), "").unwrap();
            common::git_in(&at, &["add", "--intent-to-add", "intended"]);
            common::git_in(&at, &["update-index", "--skip-worktree", "skipped"]);
            std::fs::remove_file(at.join("skipped")).unwrap();
            was.replace(status(&at));
        },
        |_| {},
        |w, said| {
            let at = w.checkout();
            assert_eq!(status(&at), *was.borrow(), "{said}");
            // raw bytes: the line endings are what is asserted
            let bytes = |file: &str| std::fs::read(at.join(file)).unwrap();
            assert_eq!(bytes("keep"), b"one\r\ntwo\r\n");
            assert_eq!(bytes("sub/a"), b"one\r\ntwo\r\n");
            assert_eq!(bytes("sub/b"), b"one\ntwo\n");
            assert!(!at.join("skipped").exists());
            common::git_in(&at, &["rm", "--quiet", "--cached", "intended"]);
            common::git_in(&at, &["commit", "--quiet", "-m", "staged"]);
            std::fs::remove_file(at.join("intended")).unwrap();
            common::git_in(&at, &["update-index", "--no-skip-worktree", "skipped"]);
            common::git_in(&at, &["checkout", "--", "skipped"]);
            rwv(&w.workweave, &["lock", "--commit"]);
        },
    );
}

/// A git killed in the checkout leaves its lock on the index in the record.
#[test]
fn a_lock_a_killed_git_left_on_the_index_does_not_keep_a_checkout_away() {
    let record = std::cell::RefCell::new(PathBuf::new());
    brought_back(
        |w| {
            stage(&w.checkout(), "new", "staged\n");
            let dir = common::git_in(w.checkout(), &["rev-parse", "--absolute-git-dir"]);
            record.replace(dir.into());
            std::fs::write(record.borrow().join("index.lock"), "").unwrap();
        },
        |_| {},
        |w, said| {
            assert!(record.borrow().join("index.lock").exists(), "{said}");
            assert_eq!(status(&w.checkout()), format!("## {BRANCH}\nA  new\n"));
        },
    );
}

#[test]
fn a_checkout_whose_making_again_was_killed_comes_back_by_the_next_run() {
    for killed in [&["update"][..], &["doctor", "--fix"]] {
        brought_back(
            |w| stage(&w.checkout(), "new", "staged\n"),
            |w| {
                let mut cmd = common::rwv_std();
                cmd.args(killed).current_dir(&w.workweave);
                let pause = w._tmp.path().join("pause");
                common::pause::Paused::spawn(cmd, "bring-back-written", &pause)
                    .expect("held before the index is replaced")
                    .kill();
                assert!(!w.checkout().exists());
            },
            |w, said| {
                let there = format!("## {BRANCH}\nA  new\n");
                assert_eq!(status(&w.checkout()), there, "{said}");
                let left = common::git_in(w.canonical(), &["worktree", "list", "--porcelain"]);
                assert_eq!(left.matches("worktree ").count(), 2, "{left}");
            },
        );
    }
}

#[test]
fn a_commit_no_branch_has_in_a_deleted_checkout_comes_back() {
    let commit = std::cell::RefCell::new(String::new());
    brought_back(
        |w| {
            common::git_in(w.checkout(), &["checkout", "--quiet", "--detach"]);
            commit.replace(w.commit_unlanded());
        },
        |_| {},
        |w, said| {
            assert!(said.contains("kept of it, detached at"), "{said}");
            let there = (commit.borrow().clone(), "## HEAD (no branch)\n".to_owned());
            assert_eq!(stands(&w.checkout()), there, "{said}");
        },
    );
}

/// On the branch where it stands now, what is staged would take back what the
/// branch gained. `rwv update` takes the checkout along to its branch then, and
/// what is staged with it.
#[test]
fn what_was_staged_comes_back_on_its_own_commit_where_the_branch_moved_or_is_gone() {
    let was = std::cell::RefCell::new(String::new());
    for gone in [false, true] {
        brought_back(
            |w| {
                was.replace(head(&w.checkout()));
                stage(&w.checkout(), "new", "staged\n");
            },
            |w| {
                let branch = format!("refs/heads/{BRANCH}");
                let tree = format!("{branch}^{{tree}}");
                let beyond = ["commit-tree", "-p", &branch, "-m", "beyond", &tree];
                let beyond = common::git_in(w.canonical(), &beyond);
                match gone {
                    true => common::git_in(w.canonical(), &["update-ref", "-d", &branch]),
                    false => common::git_in(w.canonical(), &["update-ref", &branch, beyond.trim()]),
                };
            },
            |w, said| {
                if said.contains("rwv update:") {
                    let there = format!("## {BRANCH}\nA  new\n");
                    assert_eq!(status(&w.checkout()), there, "{said}");
                    return;
                }
                let there = (
                    was.borrow().clone(),
                    "## HEAD (no branch)\nA  new\n".to_owned(),
                );
                assert_eq!(stands(&w.checkout()), there, "{said}");
            },
        );
    }
}

#[test]
fn a_checkout_whose_record_does_not_read_is_made_anew_once_the_record_is_moved_out() {
    let record = |w: &Weave| {
        let records = w.canonical().join(".git/worktrees");
        let mut all = std::fs::read_dir(records).unwrap();
        all.next().unwrap().unwrap().path()
    };
    brought_back(
        |w| stage(&w.checkout(), "new", "staged\n"),
        |w| std::fs::write(record(w).join("index"), "broken").unwrap(),
        |w, said| {
            assert_names(
                said,
                &["could not be read", "Move the record out of the clone"],
            );
            assert!(!w.checkout().exists(), "{said}");
            std::fs::rename(record(w), w.primary.with_file_name("record")).unwrap();
            let said = text(&rwv(&w.workweave, &["update"]));
            assert!(said.contains("attached to its branch"), "{said}");
            assert_eq!(status(&w.checkout()), format!("## {BRANCH}\n"));
        },
    );
}

/// What the record of a checkout says of where it stood, its last line apart
/// from the branch.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Logged {
    Nothing,
    /// As git writes where it only verified the branch.
    NoNewId,
}

fn leave_logged(checkout: &Path, logged: Logged) {
    let git_dir = PathBuf::from(common::git_in(
        checkout,
        &["rev-parse", "--absolute-git-dir"],
    ));
    let log = git_dir.join("logs/HEAD");
    match logged {
        Logged::Nothing => std::fs::remove_file(log).unwrap(),
        Logged::NoNewId => {
            let mut text = std::fs::read_to_string(&log).unwrap();
            let (at, none) = (head(checkout), "0".repeat(40));
            text += &format!("{at} {none} a <a@example.invalid> 1700000000 +0000\n");
            std::fs::write(log, text).unwrap();
        }
    }
}

/// Moves `branch` of the repository at `store` on by a commit adding
/// `moved.txt`, made in a clone of it.
fn moves_on(store: &Path, branch: &str) {
    let tmp = common::tempdir().unwrap();
    let clone = tmp.path().join("clone");
    let from = store.to_string_lossy();
    let into = clone.to_string_lossy();
    common::git_in(
        store,
        &["clone", "--quiet", "--branch", branch, &from, &into],
    );
    stage(&clone, "moved.txt", "moved\n");
    common::git_in(&clone, &["commit", "--quiet", "-m", "moved"]);
    common::git_in(store, &["fetch", "--quiet", &into, "HEAD"]);
    let branch = format!("refs/heads/{branch}");
    common::git_in(store, &["update-ref", &branch, "FETCH_HEAD"]);
}

/// `checkout`, brought back once its branch moved on from `was`: at the tip and
/// clean where nothing was staged, else with that, and with nothing taken back
/// of what the branch took where the log says where the checkout stood.
fn assert_came_back(checkout: &Path, was: &str, logged: Logged, staged: bool, said: &str) {
    let case = format!("{logged:?}, staged {staged}: {said}");
    let has = common::git_in(checkout, &["status", "--porcelain"]);
    if !staged {
        assert_eq!(has, "", "{case}");
        assert!(checkout.join("moved.txt").exists(), "{case}");
        common::git_in(checkout, &["symbolic-ref", "HEAD"]);
        return;
    }
    assert!(has.contains("A  new"), "{case}");
    assert!(said.contains("diff --cached` "), "{case}");
    if logged == Logged::NoNewId {
        assert_eq!(has, "A  new", "{case}");
        match said.contains("rwv update:") {
            true => assert!(checkout.join("moved.txt").exists(), "{case}"),
            false => assert_eq!(head(checkout), was, "{case}"),
        }
    }
}

const LOGGED: [(Logged, bool); 4] = [
    (Logged::Nothing, false),
    (Logged::Nothing, true),
    (Logged::NoNewId, false),
    (Logged::NoNewId, true),
];

#[test]
fn a_checkout_whose_log_names_no_commit_has_nothing_staged_by_nobody() {
    for (logged, staged) in LOGGED {
        let was = std::cell::RefCell::new(String::new());
        brought_back(
            |w| {
                if staged {
                    stage(&w.checkout(), "new", "staged\n");
                }
                was.replace(head(&w.checkout()));
                leave_logged(&w.checkout(), logged);
            },
            |w| moves_on(&w.canonical(), BRANCH),
            |w, said| {
                let was = was.borrow();
                assert_came_back(&w.checkout(), &was, logged, staged, said);
            },
        );
    }
}

#[test]
fn a_project_checkout_whose_log_names_no_commit_has_nothing_staged_by_nobody() {
    for (logged, staged) in LOGGED {
        let w = Weave::new();
        let project = w.workweave.join("projects/demo");
        if staged {
            stage(&project, "new", "staged\n");
        }
        let was = head(&project);
        leave_logged(&project, logged);
        std::fs::remove_dir_all(&project).unwrap();
        moves_on(&w.primary.join("projects/demo"), BRANCH);
        let said = text(&run(&w.primary, &["doctor", "--fix"]));
        assert_came_back(&project, &was, logged, staged, &said);
    }
}

#[test]
fn a_submodule_of_a_deleted_checkout_comes_back_with_what_only_it_held() {
    let was = std::cell::RefCell::new((String::new(), String::new()));
    let submodule = |w: &Weave| w.checkout().join("vendor/sub");
    brought_back(
        |w| {
            let url = common::file_url(w._tmp.path().join("origins/acme/alpha.git"));
            let add = ["submodule", "--quiet", "add", &url, "vendor/sub"];
            let mut args = vec!["-c", "protocol.file.allow=always"];
            args.extend(add);
            common::git_in(w.checkout(), &args);
            common::git_in(w.checkout(), &["commit", "--quiet", "-m", "submodule"]);
            common::LineEndings::Converted.pin(&submodule(w));
            stage(&submodule(w), "file", "one\ntwo\n");
            common::git_in(submodule(w), &["commit", "--quiet", "-m", "only here"]);
            stage(&submodule(w), "new", "staged\n");
            was.replace(stands(&submodule(w)));
        },
        |_| {},
        |w, said| {
            assert_eq!(stands(&submodule(w)), *was.borrow(), "{said}");
            assert_eq!(
                common::read_normalized(submodule(w).join("new")),
                "staged\n"
            );
        },
    );
}

/// Stage a file, a link or a submodule's commit at `path` of `checkout` whatever
/// stands on the disk in a spelling of that path.
fn stage_entry(checkout: &Path, mode: &str, path: &str, text: &str) {
    let source = checkout.with_file_name("staged-text");
    std::fs::write(&source, text).unwrap();
    let hash = ["hash-object", "-w", "--no-filters", "--"];
    let blob = common::git_in(
        checkout,
        &[&hash[..], &[&source.to_string_lossy()]].concat(),
    );
    std::fs::remove_file(source).unwrap();
    let entry = format!("{mode},{},{path}", blob.trim());
    let add = ["-c", "core.ignorecase=false", "update-index", "--add"];
    common::git_in(checkout, &[&add[..], &["--cacheinfo", &entry]].concat());
}

/// What a making again leaves beside a checkout, or in its record, unfinished.
fn left_unfinished(w: &Weave) -> Vec<String> {
    let beside = w.checkout().parent().unwrap().to_path_buf();
    let records = w.canonical().join(".git/worktrees");
    let records = std::fs::read_dir(records).unwrap();
    let mut dirs: Vec<PathBuf> = records.map(|record| record.unwrap().path()).collect();
    dirs.push(beside);
    dirs.iter()
        .flat_map(|dir| std::fs::read_dir(dir).unwrap())
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("rwv-relink"))
        .collect()
}

const NOT_FOLDING_HERE_RELINK: &str = "this filesystem does not fold case, so bringing back \
     a checkout two of whose names are one here is unexercised";

#[test]
fn a_checkout_two_of_whose_names_are_one_on_this_disk_comes_back_as_git_makes_it() {
    let folds = std::cell::Cell::new(true);
    brought_back(
        |w| {
            folds.set(filesystem_folds_case(w._tmp.path()));
            stage_entry(&w.checkout(), "100644", "case", "lower\n");
            stage_entry(&w.checkout(), "100644", "CASE", "UPPER\n");
            common::git_in(w.checkout(), &["commit", "--quiet", "-m", "case"]);
            stage(&w.checkout(), "new", "staged\n");
        },
        |_| {},
        |w, said| {
            let differs = match folds.get() {
                true => " M CASE\n",
                false => "",
            };
            let there = format!("## {BRANCH}\n{differs}A  new\n");
            assert_eq!(status(&w.checkout()), there, "{said}");
            let case = common::read_normalized(w.checkout().join("case"));
            assert_eq!(case, "lower\n");
            assert_eq!(left_unfinished(w), Vec::<String>::new());
        },
    );
    if !folds.get() {
        common::report_skip(NOT_FOLDING_HERE_RELINK);
    }
}

#[test]
fn a_link_named_like_a_submodules_folder_leads_no_write_out_of_a_checkout_brought_back() {
    let outside = |w: &Weave| w._tmp.path().join("outside");
    let folds = std::cell::Cell::new(true);
    brought_back(
        |w| {
            folds.set(filesystem_folds_case(w._tmp.path()));
            std::fs::create_dir_all(outside(w).join("sub")).unwrap();
            let url = common::file_url(w._tmp.path().join("origins/acme/alpha.git"));
            let add = ["submodule", "--quiet", "add", &url, "LIBS/sub"];
            let local = ["-c", "protocol.file.allow=always"];
            common::git_in(w.checkout(), &[&local[..], &add[..]].concat());
            stage_entry(
                &w.checkout(),
                "120000",
                "libs",
                &outside(w).to_string_lossy(),
            );
            common::git_in(w.checkout(), &["commit", "--quiet", "-m", "link"]);
        },
        |_| {},
        |w, said| {
            assert!(said.contains("brought back from the record"), "{said}");
            let written = std::fs::read_dir(outside(w).join("sub")).unwrap().count();
            assert_eq!(written, 0, "{said}");
        },
    );
    if !folds.get() {
        common::report_skip(NOT_FOLDING_HERE_RELINK);
    }
}

#[test]
fn a_checkout_that_cannot_be_written_leaves_nothing_behind_and_its_line_gives_the_folder_back() {
    let lost = std::cell::RefCell::new(String::new());
    brought_back(
        |w| {
            stage(&w.checkout(), "lost", "nowhere else\n");
            common::git_in(w.checkout(), &["commit", "--quiet", "-m", "lost"]);
            stage(&w.checkout(), "new", "staged\n");
            let blob = common::git_in(w.checkout(), &["rev-parse", "HEAD:lost"]);
            lost.replace(blob.trim().to_owned());
        },
        |w| {
            let (dir, file) = (&lost.borrow()[..2], &lost.borrow()[2..]);
            let object = w.canonical().join(".git/objects").join(dir).join(file);
            std::fs::rename(object, w._tmp.path().join("taken")).unwrap();
        },
        |w, said| {
            assert!(said.contains(&*lost.borrow()), "git's reason: {said}");
            assert_eq!(left_unfinished(w), Vec::<String>::new());
            let clone = repoweave::path_spelling::command_word(&w.canonical());
            let steps = [
                format!("make the folder {} again", w.checkout().display()),
                format!("`git -C {clone} worktree repair`"),
            ];
            assert_names(said, &steps.each_ref().map(String::as_str));

            std::fs::create_dir(w.checkout()).unwrap();
            common::git_in(w.canonical(), &["worktree", "repair"]);
            let marked = common::git_in(w.checkout(), &["diff", "--cached", "--name-only"]);
            assert_eq!(marked.trim(), "new");
        },
    );
}

#[test]
fn a_rebase_stopped_in_a_deleted_checkout_comes_back_with_its_conflict() {
    brought_back(
        |w| {
            let at = w.checkout();
            let commit = |text| {
                stage(&at, "README", text);
                common::git_in(&at, &["commit", "--quiet", "-m", text]);
            };
            common::git_in(&at, &["checkout", "--quiet", "-b", "other"]);
            commit("theirs");
            common::git_in(&at, &["checkout", "--quiet", BRANCH]);
            commit("mine");
            let mut rebase = common::git();
            let stopped = rebase.current_dir(&at).args(["rebase", "other"]).output();
            assert!(!stopped.unwrap().status.success());
        },
        |_| {},
        |w, said| {
            let conflict = common::read_normalized(w.checkout().join("README"));
            assert!(conflict.contains("<<<<<<<"), "{said}\n{conflict}");
            let resolved = common::git_in(w.checkout(), &["rebase", "--abort"]);
            assert_eq!(
                status(&w.checkout()),
                format!("## {BRANCH}\n"),
                "{resolved}"
            );
        },
    );
}

/// Neither a repair of records alone, nor one in the primary beside a workweave
/// whose disk is away, drops what a record holds.
#[test]
fn a_repair_drops_no_record_of_a_checkout_that_can_come_back() {
    let w = Weave::new();
    let beside = ["workweave", "create", "--project", "demo", "away"];
    rwv(&w.primary, &beside);
    let sibling = w.workweave.with_file_name("demo--away");
    let elsewhere = w._tmp.path().join("unplugged");
    stage(&common::under(&sibling, MEMBER), "new", "away\n");
    let was = stands(&common::under(&sibling, MEMBER));
    std::fs::rename(&sibling, &elsewhere).unwrap();
    stage(&w.checkout(), "new", "staged\n");
    std::fs::remove_dir_all(w.checkout()).unwrap();

    let records_only = ["doctor", "--fix", "--kind", "stale-checkout-registration"];
    run(&w.primary, &records_only);
    let said = doctor_fix(&w.primary);

    let there = format!("## {BRANCH}\nA  new\n");
    assert_eq!(status(&w.checkout()), there, "{said}");
    assert!(!sibling.exists());
    std::fs::rename(&elsewhere, &sibling).unwrap();
    assert_eq!(stands(&common::under(&sibling, MEMBER)), was);
}

// ---------------------------------------------------------------------------
// `rwv each` names the same repair wherever it runs.
// ---------------------------------------------------------------------------

fn each_advice(dir: &Path) -> String {
    let rwv_bin = PathBuf::from(env!("CARGO_BIN_EXE_rwv"));
    let bins = rwv_bin.parent().unwrap().to_path_buf();
    let rest = std::env::var_os("PATH").unwrap_or_default();
    let path =
        std::env::join_paths(std::iter::once(bins).chain(std::env::split_paths(&rest))).unwrap();
    let out = common::rwv()
        .args(["each", "--", "git", "status"])
        .current_dir(dir)
        .env("PATH", path)
        .output()
        .unwrap();
    let report = text(&out);
    report
        .lines()
        .find(|l| l.contains(&format!("{MEMBER}: not present on disk")))
        .unwrap_or_else(|| panic!("no not-present line:\n{report}"))
        .to_owned()
}

const EACH_STEPS: &[&str] = &["run `rwv update`", "then `rwv doctor --fix`"];

#[test]
fn rwv_each_advice_in_the_workweave_restores_a_removed_checkout() {
    let (w, tip, before, unlanded) = removed_checkout(Branch::Moved);
    assert_names(&each_advice(&w.workweave), EACH_STEPS);
    rwv(&w.workweave, &["update"]);
    doctor_fix(&w.workweave);
    assert_restored(&w, &tip, &before, unlanded.as_deref());
}

#[test]
fn rwv_each_advice_in_the_primary_restores_a_deleted_canonical_clone_and_its_workweave() {
    let w = Weave::new();
    std::fs::remove_dir_all(w.canonical()).unwrap();
    assert_names(&each_advice(&w.primary), EACH_STEPS);
    rwv(&w.primary, &["update"]);
    doctor_fix(&w.primary);

    assert_eq!(status(&w.checkout()), format!("## {BRANCH}\n"));
    assert_eq!(findings(&w.primary, true), Vec::<String>::new());
    assert_eq!(findings(&w.workweave, false), Vec::<String>::new());
}

/// A locked registration is never dropped: the removed checkout is not
/// restored, and the refusal names the unlock that frees the slot.
#[test]
fn a_locked_registration_of_a_removed_checkout_is_left_and_named() {
    let w = Weave::new();
    let tip = w.branch_tip();
    common::git_in(
        w.canonical(),
        &["worktree", "lock", &w.checkout().to_string_lossy()],
    );
    std::fs::remove_dir_all(w.checkout()).unwrap();

    let out = common::rwv()
        .args(["update"])
        .current_dir(&w.workweave)
        .output()
        .unwrap();
    let refusal = text(&out);
    assert!(!out.status.success(), "{refusal}");
    assert_names(&refusal, &["it is locked", "worktree unlock"]);
    assert!(!w.checkout().exists());
    assert_eq!(w.branch_tip(), tip);

    common::git_in(
        w.canonical(),
        &["worktree", "unlock", &w.checkout().to_string_lossy()],
    );
    rwv(&w.workweave, &["update"]);
    assert_eq!(status(&w.checkout()), format!("## {BRANCH}\n"));
}

/// The one command a refusal over the locked record of `gone` in `clone` names:
/// git's own words name a prune beside it, which drops what the record holds.
fn assert_names_unlock_alone(said: &str, clone: &Path, gone: &Path) {
    let [clone, gone] = [clone, gone].map(repoweave::path_spelling::command_word);
    let unlock = format!("`git -C {clone} worktree unlock {gone}`");
    assert!(said.contains(&unlock), "{said}");
    assert!(!said.contains("prune"), "{said}");
}

#[test]
fn a_locked_project_checkout_deleted_by_hand_stays_as_recorded_until_it_is_unlocked() {
    for is_on_branch in [true, false] {
        let w = Weave::new();
        let (clone, project) = ("projects/demo", w.workweave.join("projects/demo"));
        let clone = w.primary.join(clone);
        if !is_on_branch {
            common::git_in(&project, &["checkout", "--quiet", "--detach"]);
        }
        stage(&project, "new", "staged\n");
        let was = stands(&project);
        let at = project.to_string_lossy().into_owned();
        common::git_in(&clone, &["worktree", "lock", &at]);
        std::fs::remove_dir_all(&project).unwrap();

        for _ in 0..2 {
            let refused = run(&w.workweave, &["doctor", "--fix"]);
            assert!(!refused.status.success());
            assert_names_unlock_alone(&text(&refused), &clone, &project);
            assert!(!project.exists());
            let records = common::git_in(&clone, &["worktree", "list", "--porcelain"]);
            assert_eq!(records.matches("\nlocked").count(), 1, "{records}");
        }
        common::git_in(&clone, &["worktree", "unlock", &at]);
        let said = doctor_fix(&w.workweave);
        assert_eq!(stands(&project), was, "{said}");
    }
}

#[test]
fn a_create_where_a_locked_record_of_a_gone_checkout_stands_names_the_unlock_alone() {
    let w = Weave::new();
    let gone = w.checkout();
    common::git_in(&gone, &["checkout", "--quiet", "--detach"]);
    let at = gone.to_string_lossy().into_owned();
    common::git_in(w.canonical(), &["worktree", "lock", &at]);
    std::fs::remove_dir_all(&w.workweave).unwrap();
    let project = w.primary.join("projects/demo");
    common::git_in(&project, &["worktree", "prune"]);
    for clone in [&project, &w.canonical()] {
        common::git_in(clone, &["branch", "-D", BRANCH]);
    }
    let create = ["workweave", "create", "feat"];
    let refused = run(&w.primary, &create);
    assert!(!refused.status.success());
    assert_names_unlock_alone(&text(&refused), &w.canonical(), &gone);
    assert!(!w.workweave.exists());
    common::git_in(w.canonical(), &["worktree", "unlock", &at]);
    rwv(&w.primary, &create);
}

// ---------------------------------------------------------------------------
// A checkout's folder was deleted by hand, and the workweave is to go: the
// clone's record of the checkout, and what only it has, would go with it.
// ---------------------------------------------------------------------------

const DELETE: [&str; 3] = ["workweave", "delete", "feat"];

fn refused(dir: &Path, args: &[&str], gone: &str) -> String {
    let out = run(dir, args);
    let said = text(&out);
    assert_eq!(out.status.code(), Some(1), "{args:?}: {said}");
    assert!(
        said.contains(&format!("{gone}: its folder is gone")),
        "{said}"
    );
    said
}

/// Type the three lines a refusal over the folder of `gone` names.
fn by_git(said: &str, clone: &Path, gone: &Path) {
    let [at, store] = [gone, clone].map(repoweave::path_spelling::command_word);
    let steps = [
        format!("Make the folder {} again", gone.display()),
        format!("`git -C {store} worktree repair`"),
        format!("`git -C {at} restore .`"),
    ];
    assert_names(said, &steps.each_ref().map(String::as_str));
    std::fs::create_dir_all(gone).unwrap();
    common::git_in(clone, &["worktree", "repair"]);
    common::git_in(gone, &["restore", "."]);
}

#[test]
fn a_delete_over_a_checkout_whose_folder_is_gone_takes_nothing_and_names_what_brings_it_back() {
    for (place, is_listed) in [(MEMBER, true), (MEMBER, false), ("projects/demo", true)] {
        let w = Weave::new();
        let (gone, clone) = (w.workweave.join(place), w.primary.join(place));
        common::git_in(&gone, &["checkout", "--quiet", "--detach"]);
        stage(&gone, "kept", "on no branch\n");
        common::git_in(&gone, &["commit", "--quiet", "-m", "kept"]);
        stage(&gone, "new", "staged\n");
        let was = stands(&gone);
        if !is_listed {
            rwv(&w.workweave, &["member", "remove", MEMBER]);
        }
        std::fs::remove_dir_all(&gone).unwrap();
        let before = common::git_in(&clone, &["worktree", "list", "--porcelain"]);
        let stay = [MEMBER, "projects/demo"].map(|c| w.workweave.join(c).join(".git").exists());

        let said = refused(&w.primary, &DELETE, place);

        let after = common::git_in(&clone, &["worktree", "list", "--porcelain"]);
        assert_eq!(after, before);
        let stood = [MEMBER, "projects/demo"].map(|c| w.workweave.join(c).join(".git").exists());
        assert_eq!(stood, stay);
        assert!(!w.workweave.join(".rwv-deleting").exists());
        if place == MEMBER && is_listed {
            assert_names(&said, &[" update`"]);
            let updated = run(&w.workweave, &["update"]);
            assert_eq!(updated.status.code(), Some(3), "{}", text(&updated));
        } else {
            by_git(&said, &clone, &gone);
        }
        assert_eq!(stands(&gone), was);
        let judged = run(&w.primary, &DELETE);
        assert_eq!(judged.status.code(), Some(1));
        assert!(text(&judged).contains("edits dirty"), "{}", text(&judged));
    }
}

#[test]
fn a_retire_over_a_checkout_whose_folder_is_gone_lands_nothing_until_it_is_back() {
    let w = Weave::new();
    w.commit_unlanded();
    rwv(&w.workweave, &["lock", "--commit"]);
    stage(&w.checkout(), "new", "staged\n");
    std::fs::remove_dir_all(w.checkout()).unwrap();
    let was = head(&w.canonical());

    let said = refused(&w.workweave, &["land", "--retire"], MEMBER);

    assert_eq!(head(&w.canonical()), was);
    assert_names(&said, &["`rwv update`"]);
    rwv(&w.workweave, &["update"]);
    common::git_in(w.checkout(), &["commit", "--quiet", "-m", "new"]);
    rwv(&w.workweave, &["land", "--retire"]);
    assert!(!w.workweave.exists());
    assert!(w.canonical().join("new").is_file());
}

#[test]
fn a_landed_workweave_whose_checkouts_folder_is_gone_stays_until_it_is_back() {
    let w = Weave::new();
    let tip = w.commit_unlanded();
    rwv(&w.workweave, &["lock", "--commit"]);
    std::fs::write(w.workweave.join("mine.txt"), "mine\n").unwrap();
    assert!(!run(&w.workweave, &["land", "--retire"]).status.success());
    std::fs::remove_file(w.workweave.join("mine.txt")).unwrap();
    stage(&w.checkout(), "new", "staged\n");
    std::fs::remove_dir_all(w.checkout()).unwrap();

    let said = refused(&w.primary, &DELETE, MEMBER);

    assert_eq!(head(&w.canonical()), tip, "the landing is done");
    assert_names(&said, &[" update`"]);
    rwv(&w.workweave, &["update"]);
    let judged = text(&run(&w.primary, &DELETE));
    assert!(judged.contains("edits dirty"), "{judged}");
    common::git_in(w.checkout(), &["rm", "--quiet", "--force", "new"]);
    rwv(&w.primary, &DELETE);
    assert!(!w.workweave.exists());
}

#[test]
fn a_record_of_a_gone_checkout_that_does_not_read_holds_a_delete_and_goes_by_the_line_printed() {
    for place in [MEMBER, "projects/demo"] {
        let w = Weave::new();
        let gone = w.workweave.join(place);
        let record = common::git_in(&gone, &["rev-parse", "--absolute-git-dir"]);
        std::fs::remove_dir_all(&gone).unwrap();
        std::fs::write(Path::new(record.trim()).join("index"), "broken\n").unwrap();
        let out = run(
            &w.primary,
            &[&DELETE[..], &["--discard-uncommitted"]].concat(),
        );
        let said = text(&out);
        assert!(!out.status.success() && w.workweave.exists(), "{said}");
        assert!(said.contains("could not be read"), "{said}");
        let mut lines = said.split('`').skip(1).step_by(2);
        let line = lines.find(|line| line.contains(" worktree remove "));
        let line = line.unwrap_or_else(|| panic!("{said}"));
        let clone = repoweave::path_spelling::command_word(&common::under(&w.primary, place));
        assert!(line.contains(&clone), "{line}");
        let ran = common::run_advised(line, &w.primary);
        assert!(ran.status.success(), "`{line}`: {}", text(&ran));
        rwv(&w.primary, &DELETE);
        assert!(!w.workweave.exists());
    }
}

/// The removal was killed inside git, with the folder deleted and the record not.
#[cfg(feature = "test-pause")]
#[test]
fn a_removal_cut_short_after_it_took_a_folder_is_no_folder_deleted_by_hand() {
    for (cut, on) in [
        (&DELETE[..], &DELETE[..]),
        (&["land", "--retire"], &["land", "--continue"]),
    ] {
        let w = Weave::new();
        let dir = match cut == DELETE {
            true => &w.primary,
            false => &w.workweave,
        };
        let mut cmd = common::rwv_std();
        cmd.args(cut).current_dir(dir);
        common::pause::Paused::spawn(cmd, "remove-marked", &w._tmp.path().join("pause"))
            .unwrap_or_else(|e| panic!("{e}"))
            .kill();
        std::fs::remove_dir_all(w.checkout()).unwrap();
        rwv(dir, on);
        assert!(!w.workweave.exists());
    }
}

// ---------------------------------------------------------------------------
// The canonical clone is deleted while the workweave's lock pins a commit it
// never pushed: no clone holds the pin or the branch again. The finding
// names the consent that relinks the checkout without them.
// ---------------------------------------------------------------------------

#[test]
fn a_pin_lost_with_the_deleted_clone_is_given_up_under_consent_keeping_the_files() {
    let w = Weave::new();
    w.commit_unlanded();
    rwv(&w.workweave, &["lock", "--commit"]);
    std::fs::write(w.checkout().join("extra"), "uncommitted\n").unwrap();
    std::fs::remove_dir_all(w.canonical()).unwrap();

    let printed = advice(&w.primary, &["doctor", "--all"], "canonical clone for");
    assert_names(
        &printed,
        &[
            "`rwv update --project demo`",
            "`rwv doctor --all --fix` there",
            "`--fix --abandon-lost-pins`",
        ],
    );
    rwv(&w.primary, &["update", "--project", "demo"]);
    let fixed = doctor_fix(&w.primary);
    assert!(
        !fixed.contains("retracted"),
        "the workweave's branch is kept: {fixed}"
    );
    let found = findings(&w.primary, true);
    assert!(
        found.contains(&format!("workweave-drift/dangling-link-unfetched {MEMBER}"))
            && !found.iter().any(|f| f.starts_with("alignment")),
        "{found:?}"
    );
    let printed = advice(
        &w.primary,
        &["doctor"],
        "checkout link to a missing VCS directory",
    );
    assert_names(
        &printed,
        &[
            "in no clone",
            format!(
                "`rwv doctor --fix --abandon-lost-pins {}`",
                repoweave::path_spelling::command_word(&w.checkout())
            )
            .as_str(),
            "keeping every file",
        ],
    );

    let other = common::rwv()
        .args(["doctor", "--fix", "--abandon-lost-pins"])
        .arg(w.workweave.join("not-a-member"))
        .current_dir(&w.primary)
        .output()
        .unwrap();
    assert!(!other.status.success(), "{}", text(&other));
    assert!(
        text(&other).contains("names no workweave checkout of this run's scope"),
        "{}",
        text(&other)
    );
    assert!(
        findings(&w.primary, true)
            .contains(&format!("workweave-drift/dangling-link-unfetched {MEMBER}")),
        "a refused value relinks nothing"
    );

    let out = common::rwv()
        .args(["doctor", "--fix", "--abandon-lost-pins"])
        .arg(w.checkout())
        .current_dir(&w.primary)
        .output()
        .unwrap();
    let relinked = text(&out);
    assert!(
        relinked.contains("the commit the canonical clone stands on; its pinned revision")
            && relinked.contains("was given up"),
        "{relinked}"
    );

    let again = common::rwv()
        .args(["doctor", "--fix", "--abandon-lost-pins"])
        .arg(w.checkout())
        .current_dir(&w.primary)
        .output()
        .unwrap();
    assert!(again.status.success(), "{}", text(&again));
    assert!(
        text(&again).contains("already relinked; nothing to do"),
        "{}",
        text(&again)
    );

    let canonical_head = head(&w.canonical());
    assert_eq!(w.branch_tip(), canonical_head);
    assert_eq!(head(&w.checkout()), canonical_head);
    let after = status(&w.checkout());
    for kept in ["?? extra", "?? unlanded"] {
        assert!(after.contains(kept), "every file is kept: {after}");
    }
    assert_eq!(
        std::fs::read_to_string(w.checkout().join("unlanded")).unwrap(),
        "work\n"
    );

    common::git_in(w.checkout(), &["add", "-A"]);
    common::git_in(w.checkout(), &["commit", "--quiet", "-m", "recommitted"]);
    rwv(&w.workweave, &["member", "pin", MEMBER, "HEAD", "--commit"]);
    assert_eq!(findings(&w.workweave, false), Vec::<String>::new());
    assert_eq!(findings(&w.primary, true), Vec::<String>::new());
}

// ---------------------------------------------------------------------------
// A create over a branch that stands elsewhere than the create would start it
// refuses, naming it; once the operator renames that branch the commits stay
// under the new name and the create goes through.
// ---------------------------------------------------------------------------

#[test]
fn a_create_over_a_moved_branch_refuses_and_succeeds_once_it_is_renamed() {
    let w = Weave::new();
    let unlanded = w.commit_unlanded();
    std::fs::remove_dir_all(&w.workweave).unwrap();
    for clone in [w.canonical(), w.primary.join("projects/demo")] {
        common::git_in(clone, &["worktree", "prune"]);
    }
    doctor_fix(&w.primary);

    let out = common::rwv()
        .args(["workweave", "create", "--project", "demo", "feat"])
        .current_dir(&w.primary)
        .output()
        .unwrap();
    let refusal = text(&out);
    assert!(!out.status.success(), "{refusal}");
    assert!(
        refusal.contains("name exists (demo--feat)"),
        "the refusal names the branch in the way: {refusal}"
    );
    common::git_in(w.canonical(), &["branch", "-m", "demo--feat", "keep-feat"]);
    common::git_in(
        w.primary.join("projects/demo"),
        &["branch", "-m", "demo--feat", "keep-project-feat"],
    );

    rwv(
        &w.primary,
        &["workweave", "create", "--project", "demo", "feat"],
    );
    common::git_in(
        w.canonical(),
        &[
            "merge-base",
            "--is-ancestor",
            &unlanded,
            "refs/heads/keep-feat",
        ],
    );
    assert_eq!(status(&w.checkout()), format!("## {BRANCH}\n"));
    assert_eq!(findings(&w.workweave, false), Vec::<String>::new());
}
