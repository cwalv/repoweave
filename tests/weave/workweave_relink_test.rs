//! A workweave member checkout that git can no longer open, or that is gone,
//! is given back through what the canonical clone still holds for it: its
//! registration of the checkout, else the workweave's branch at its own tip,
//! else that branch created at the revision `rwv.lock` pins. Each test
//! follows the advice the tool prints and asserts the state it leaves: the
//! checkout opens, the branch tip did not move, the commits are reachable,
//! and doctor reports what it reported before the damage.

use std::path::{Path, PathBuf};
use std::process::Output;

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

fn rwv(dir: &Path, args: &[&str]) -> Output {
    let out = common::rwv().args(args).current_dir(dir).output().unwrap();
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
    let out = common::rwv()
        .args(["doctor", "--fix"])
        .current_dir(dir)
        .output()
        .unwrap();
    text(&out)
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
    for step in steps {
        assert!(
            advice.contains(step),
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
        fixed.contains("relinked through the registration"),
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
    assert_names(
        &refusal,
        &["holds a locked registration of", "worktree unlock"],
    );
    assert!(!w.checkout().exists());
    assert_eq!(w.branch_tip(), tip);

    common::git_in(
        w.canonical(),
        &["worktree", "unlock", &w.checkout().to_string_lossy()],
    );
    rwv(&w.workweave, &["update"]);
    assert_eq!(status(&w.checkout()), format!("## {BRANCH}\n"));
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
