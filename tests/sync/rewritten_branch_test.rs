//! `rwv lock`, `rwv sync` and `rwv land` over a branch that git moved off the
//! commit the lock pins: the lock follows where something stands in that
//! commit's place, and asks where nothing does.

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;

use common::cli::refused;
use common::{git_in, rwv, PushWorkspace};
use repoweave::diagnosis::State;

const PROJECT: &str = "p";
const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";
const LOCK: &[&str] = &["lock", "--commit"];
const SYNC: &[&str] = &["sync"];
const LAND: &[&str] = &["land"];
const EACH: [&[&str]; 3] = [LOCK, SYNC, LAND];
const FOLLOWS: &str = "github/acme/app: the lock follows your rewritten branch (it pinned ";

/// A weave whose workweave `w` has a commit of its own in `app`.
struct Weave {
    w: PushWorkspace,
    at: PathBuf,
    /// The commit of `w`'s own.
    mine: String,
}

impl Weave {
    fn with(history: &str) -> Self {
        let members = [(APP, "owned"), (LIB, "owned")];
        let w = common::build_workspace_with(PROJECT, &members, Some(history));
        let at = w.workspace.parent().unwrap().join(".workweaves/p--w");
        let mut weave = Self {
            w,
            at,
            mine: String::new(),
        };
        weave.in_primary(&["workweave", "create", "--project", PROJECT, "w"]);
        weave.mine = commit_in(&weave.app(), "mine", "mine\n");
        weave
    }

    fn unlocked() -> Self {
        Self::with("linear")
    }

    /// With that commit in `w`'s lock.
    fn locked() -> Self {
        let weave = Self::unlocked();
        weave.done(LOCK);
        weave
    }

    fn primary(&self) -> &Path {
        &self.w.workspace
    }

    fn app(&self) -> PathBuf {
        self.at.join(APP)
    }

    fn run(&self, args: &[&str]) -> Output {
        rwv().args(args).current_dir(&self.at).output().unwrap()
    }

    #[track_caller]
    fn done(&self, args: &[&str]) -> String {
        said(&common::cli::succeed(args, &self.at))
    }

    #[track_caller]
    fn in_primary(&self, args: &[&str]) -> String {
        said(&common::cli::succeed(args, self.primary()))
    }

    #[track_caller]
    fn asks(&self, args: &[&str]) -> String {
        let text = refused(&self.run(args), State::PinBackwards);
        assert_eq!(self.pin(), self.mine, "{args:?} moved the pin:\n{text}");
        text
    }

    /// The line `text` prints that begins with `prefix`, run as it stands.
    #[track_caller]
    fn types(&self, text: &str, prefix: &str) {
        let lines = text.lines().map(str::trim);
        let line = lines
            .into_iter()
            .find(|line| line.starts_with(prefix))
            .unwrap_or_else(|| panic!("no `{prefix}` line:\n{text}"));
        let ran = common::run_advised(line, &self.at);
        assert!(ran.status.success(), "{}", common::cli::describe(&ran));
    }

    fn head(&self) -> String {
        git_in(self.app(), &["rev-parse", "HEAD"])
    }

    /// The pin of `app` in `w`'s committed lock.
    fn pin(&self) -> String {
        pin_at(&self.at)
    }

    fn main_moves(&self) {
        commit_in(&self.primary().join(APP), "theirs", "theirs\n");
        self.in_primary(LOCK);
    }

    fn main_squashes_mine(&self) {
        let app = self.primary().join(APP);
        git_in(&app, &["merge", "-q", "--squash", &self.mine]);
        git_in(&app, &["commit", "-qm", "squashed"]);
        self.in_primary(LOCK);
    }

    fn reword(&self) {
        git_in(
            self.app(),
            &["commit", "-q", "--amend", "-m", "mine, reworded"],
        );
    }
}

fn said(out: &Output) -> String {
    [&out.stdout, &out.stderr]
        .map(|text| String::from_utf8_lossy(text).into_owned())
        .concat()
}

fn pin_at(workspace: &Path) -> String {
    pin_of(workspace, APP)
}

fn pin_of(workspace: &Path, repo: &str) -> String {
    let project = workspace.join("projects").join(PROJECT);
    let lock = git_in(project, &["show", "HEAD:rwv.lock"]);
    let lock: serde_json::Value = serde_json::from_str(&lock).unwrap();
    let pin = &lock["repositories"][repo]["version"];
    pin.as_str().unwrap().to_owned()
}

fn commit_in(dir: &Path, file: &str, text: &str) -> String {
    std::fs::write(dir.join(file), text).unwrap();
    git_in(dir, &["add", file]);
    git_in(dir, &["commit", "-qm", file]);
    git_in(dir, &["rev-parse", "HEAD"])
}

/// `verb` goes through and says once that the lock follows, off the pin it had.
#[track_caller]
fn follows(weave: &Weave, verb: &[&str]) {
    let text = weave.done(verb);
    let line = format!("{FOLLOWS}{})\n", &weave.mine[..12]);
    assert_eq!(text.matches(&line).count(), 1, "{verb:?}:\n{text}");
    assert_eq!(weave.pin(), weave.head(), "{verb:?}");
    assert_ne!(weave.pin(), weave.mine, "{verb:?}");
    if verb == LAND {
        assert_eq!(pin_at(weave.primary()), weave.head());
    }
}

#[test]
fn a_rebase_by_git_onto_the_moved_target_is_followed() {
    for verb in EACH {
        let weave = Weave::locked();
        weave.main_moves();
        git_in(weave.app(), &["rebase", "-q", "main"]);
        follows(&weave, verb);
        weave.done(LAND);
    }
}

#[test]
fn a_rebase_of_a_commit_no_lock_had_says_nothing() {
    for verb in EACH {
        let weave = Weave::unlocked();
        weave.main_moves();
        git_in(weave.app(), &["rebase", "-q", "main"]);
        let text = weave.done(verb);
        assert!(!text.contains("the lock follows"), "{verb:?}:\n{text}");
    }
}

#[test]
fn an_amend_is_followed_and_a_sync_with_nothing_to_take_in_leaves_the_lock() {
    let reword: fn(&Weave) = Weave::reword;
    let other_content = |weave: &Weave| {
        std::fs::write(weave.app().join("mine"), "more\n").unwrap();
        git_in(weave.app(), &["commit", "-qa", "--amend", "-m", "mine"]);
    };
    for amend in [reword, other_content] {
        for verb in [LOCK, LAND] {
            let weave = Weave::locked();
            amend(&weave);
            follows(&weave, verb);
        }
        let weave = Weave::locked();
        amend(&weave);
        let text = weave.done(SYNC);
        assert!(!text.contains("the lock follows"), "{text}");
        assert_eq!(weave.pin(), weave.mine);
        weave.main_moves();
        follows(&weave, SYNC);
        weave.done(LAND);
    }
}

#[test]
fn a_published_commit_that_is_amended_is_followed() {
    for verb in [LOCK, LAND] {
        let weave = Weave::locked();
        git_in(weave.app(), &["push", "-q", "origin", "HEAD"]);
        weave.reword();
        follows(&weave, verb);
    }
}

#[test]
fn a_branch_reset_back_asks_and_each_line_leads_on() {
    for verb in EACH {
        for line in ["git -C", "rwv member pin"] {
            let weave = Weave::locked();
            git_in(weave.app(), &["reset", "-q", "--hard", "HEAD~1"]);
            let text = weave.asks(verb);
            assert!(text.contains(" merge --ff-only "), "{text}");
            weave.types(&text, line);
            weave.done(verb);
            assert_eq!(weave.pin(), weave.head());
            assert_eq!(weave.head() == weave.mine, line == "git -C");
        }
    }
}

#[test]
fn a_reset_to_the_moved_target_asks_and_each_line_leads_on() {
    let moved: fn(&Weave) = Weave::main_moves;
    let squashed: fn(&Weave) = Weave::main_squashes_mine;
    for (main, line) in [(moved, "git -C"), (squashed, "rwv member pin")] {
        for verb in EACH {
            let weave = Weave::locked();
            main(&weave);
            git_in(weave.app(), &["reset", "-q", "--hard", "main"]);
            let text = weave.asks(verb);
            assert!(text.contains(" reset --keep "), "{text}");
            assert!(text.contains("has nothing that 'main' lacks"), "{text}");
            weave.types(&text, line);
            assert_eq!(weave.head() == weave.mine, line == "git -C");
            weave.done(verb);
        }
    }
}

#[test]
fn a_sync_after_the_target_squashed_the_locked_commit_asks_nothing() {
    let weave = Weave::locked();
    weave.main_squashes_mine();
    weave.done(SYNC);
    assert_eq!(weave.head(), git_in(weave.app(), &["rev-parse", "main"]));
    assert_eq!(weave.pin(), weave.head());
}

#[test]
fn a_commit_the_target_has_too_asks() {
    for verb in EACH {
        let weave = Weave::locked();
        weave.done(LAND);
        weave.reword();
        let text = weave.asks(verb);
        assert!(text.contains("which 'main' has too"), "{text}");
    }
}

#[test]
fn a_log_that_does_not_have_the_pin_asks() {
    let expired: fn(&Weave) = |weave| {
        weave.reword();
        let expire = ["reflog", "expire", "--expire-unreachable=now", "--all"];
        git_in(weave.app(), &expire);
    };
    let made_anew: fn(&Weave) = |weave| {
        weave.reword();
        let on = git_in(weave.app(), &["branch", "--show-current"]);
        git_in(weave.app(), &["switch", "-q", "--detach"]);
        git_in(weave.app(), &["branch", "-qD", &on]);
        git_in(weave.app(), &["switch", "-qc", &on]);
    };
    let never_kept: fn(&Weave) = |weave| {
        git_in(weave.app(), &["config", "core.logAllRefUpdates", "false"]);
        made_anew_without_a_log(weave);
    };
    for lost in [expired, made_anew, never_kept] {
        for verb in EACH {
            let weave = Weave::locked();
            lost(&weave);
            let text = weave.asks(verb);
            assert!(
                text.contains("; git no longer knows that 'p--w' once stood there"),
                "{text}"
            );
            weave.types(&text, "rwv member pin");
            weave.done(verb);
        }
    }
}

/// The branch is one git made with its log turned off, so that it stood on the
/// pin and nothing says so.
fn made_anew_without_a_log(weave: &Weave) {
    let on = git_in(weave.app(), &["branch", "--show-current"]);
    git_in(weave.app(), &["switch", "-q", "--detach"]);
    git_in(weave.app(), &["branch", "-qD", &on]);
    git_in(weave.app(), &["switch", "-qc", &on]);
    assert_eq!(weave.head(), weave.mine);
    weave.reword();
}

#[test]
fn a_pin_set_by_name_stays_and_the_line_lets_it_go_on_with_the_checkout() {
    for verb in EACH {
        let weave = Weave::locked();
        commit_in(&weave.app(), "more", "more\n");
        weave.done(&["member", "pin", APP, &weave.mine, "--commit"]);
        git_in(weave.app(), &["reset", "-q", "--hard", &weave.mine]);
        weave.reword();
        let text = if verb == LOCK {
            let out = weave.run(verb);
            assert_eq!(out.status.code(), Some(3), "{}", said(&out));
            said(&out)
        } else {
            weave.asks(verb)
        };
        assert!(text.contains("set by name"), "{text}");
        assert_eq!(weave.pin(), weave.mine);
        weave.types(&text, "rwv member pin");
        assert_eq!(weave.pin(), weave.head());

        commit_in(&weave.app(), "later", "later\n");
        weave.done(LOCK);
        assert_eq!(weave.pin(), weave.head(), "the pin went on");
        weave.done(verb);
    }
}

#[test]
fn a_pin_whose_history_is_cut_off_asks_with_the_line_that_brings_it() {
    for verb in [SYNC, LAND] {
        let weave = Weave::locked();
        weave.reword();
        let project = weave.at.join("projects").join(PROJECT);
        let id = git_in(&project, &["rev-parse", "HEAD"]);
        let store = git_in(&project, &["rev-parse", "--git-common-dir"]);
        std::fs::write(project.join(store).join("shallow"), format!("{id}\n")).unwrap();
        let text = weave.asks(verb);
        assert!(text.contains("nobody can say"), "{text}");
        assert!(text.contains("fetch --unshallow"), "{text}");
    }
}

#[test]
fn another_branch_whose_lock_still_has_the_old_commit_is_named() {
    let weave = Weave::locked();
    common::cli::succeed(&["workweave", "create", "beside"], &weave.at);
    weave.reword();
    let text = weave.done(LOCK);
    let was = &weave.mine[..12];
    let line = format!("{FOLLOWS}{was}); the lock of p p--beside still pins {was}\n");
    assert!(text.contains(&line), "{text}");
}

#[test]
fn on_a_branch_that_lands_nowhere_the_lock_follows_and_a_push_refuses_once_published() {
    for published in [false, true] {
        let weave = Weave::unlocked();
        let app = weave.primary().join(APP);
        let was = commit_in(&app, "work", "work\n");
        weave.in_primary(LOCK);
        if published {
            weave.in_primary(&["push"]);
        }
        git_in(&app, &["commit", "-q", "--amend", "-m", "amended"]);
        let text = weave.in_primary(LOCK);
        let line = format!("{FOLLOWS}{})", &was[..12]);
        assert!(text.contains(&line), "{text}");
        let tip = git_in(&app, &["rev-parse", "HEAD"]);
        assert_eq!(pin_at(weave.primary()), tip);

        let out = common::cli::run(&["push"], weave.primary());
        let on_the_remote = git_in(&app, &["ls-remote", "origin", "refs/heads/main"]);
        if published {
            refused(&out, State::PushBranchDiverged);
            assert!(on_the_remote.starts_with(&was), "{on_the_remote}");
        } else {
            assert!(out.status.success(), "{}", said(&out));
            assert!(on_the_remote.starts_with(&tip), "{on_the_remote}");
        }
    }
}

#[test]
fn a_merge_that_joined_the_old_pin_does_not_stop_the_push() {
    for followed_by in [LOCK, SYNC, LAND] {
        let weave = Weave::with("merge");
        weave.done(LOCK);
        weave.main_moves();
        if followed_by == LOCK {
            weave.done(SYNC);
        }
        git_in(weave.app(), &["rebase", "-q", "main"]);
        let text = weave.done(followed_by);
        assert!(text.contains(FOLLOWS), "{followed_by:?}:\n{text}");
        weave.done(LAND);
        assert_eq!(pin_at(weave.primary()), weave.head());
        weave.in_primary(&["push"]);
    }
}

#[test]
fn a_sync_stopped_in_another_member_records_the_followed_tip_when_it_goes_on() {
    let weave = Weave::locked();
    commit_in(&weave.at.join(LIB), "both", "mine\n");
    weave.done(LOCK);
    weave.reword();
    commit_in(&weave.primary().join(LIB), "both", "theirs\n");
    weave.in_primary(LOCK);
    let out = weave.run(SYNC);
    assert!(!out.status.success(), "{}", said(&out));
    assert!(said(&out).contains(FOLLOWS), "{}", said(&out));
    assert_eq!(weave.pin(), weave.mine);

    let lib = weave.at.join(LIB);
    std::fs::write(lib.join("both"), "both\n").unwrap();
    git_in(&lib, &["add", "both"]);
    weave.done(&["sync", "--continue"]);
    assert_eq!(weave.pin(), weave.head());
}

#[test]
fn each_later_rewrite_is_followed_off_the_pin_just_before_it() {
    for verb in [LOCK, SYNC] {
        let weave = Weave::locked();
        for n in ["once", "twice", "three times", "at last"] {
            let verb = if n == "at last" { LAND } else { verb };
            if verb == SYNC {
                commit_in(&weave.primary().join(APP), n, n);
                weave.in_primary(LOCK);
            }
            git_in(weave.app(), &["commit", "-q", "--amend", "-m", n]);
            let was = weave.pin();
            let text = weave.done(verb);
            let line = format!("{FOLLOWS}{})\n", &was[..12]);
            assert_eq!(text.matches(&line).count(), 1, "{verb:?} {n}:\n{text}");
            assert_eq!(weave.pin(), weave.head(), "{verb:?} {n}");
        }
        assert_eq!(pin_at(weave.primary()), weave.head());
    }
}

/// On a feature in the primary, where the dependency is on its own branch: a
/// workweave has it on none. Its amended commit moves no pin but by `rwv lock`,
/// and where another rule of its branch stops the verb, that rule says so.
#[test]
fn a_dependency_amended_off_its_pin_is_followed_by_lock_alone() {
    let stopped_by = |published: bool, verb: &[&str]| match (published, verb == SYNC) {
        (true, true) => None,
        (true, false) => Some(State::PushBranchDiverged),
        (false, _) => Some(State::AlignmentOnBranchWithStrayCommits),
    };
    for (published, verb) in [(true, SYNC), (true, LAND), (false, SYNC), (false, LAND)] {
        let w = common::build_workspace(PROJECT, &[(APP, "dependency"), (LIB, "owned")]);
        let done = |args: &[&str], at: &Path| said(&common::cli::succeed(args, at));
        let primary = &w.workspace;
        let app = primary.join(APP);
        done(&["workweave", "create", "--project", PROJECT, "w"], primary);
        done(&["branch", "create", "feat"], primary);
        done(&["switch", "feat"], primary);
        let was = commit_in(&app, "work", "work\n");
        if published {
            git_in(&app, &["push", "-q", "origin", "main"]);
        }
        commit_in(&primary.join(LIB), "ours", "ours\n");
        done(LOCK, primary);
        git_in(&app, &["commit", "-q", "--amend", "-m", "amended"]);
        let beside = primary.parent().unwrap().join(".workweaves/p--w");
        commit_in(&beside.join(LIB), "theirs", "theirs\n");
        done(LAND, &beside);

        let text = match stopped_by(published, verb) {
            Some(state) => refused(&common::cli::run(verb, primary), state),
            None => {
                let before = pin_of(primary, LIB);
                let text = done(verb, primary);
                assert_ne!(pin_of(primary, LIB), before, "it wrote the lock:\n{text}");
                text
            }
        };
        assert!(!text.contains("the lock follows"), "{verb:?}:\n{text}");
        assert!(!text.contains("pin backwards"), "{verb:?}:\n{text}");
        assert_eq!(pin_at(primary), was, "{verb:?}:\n{text}");

        let text = done(LOCK, primary);
        assert!(text.contains(FOLLOWS), "{text}");
        assert_eq!(pin_at(primary), git_in(&app, &["rev-parse", "HEAD"]));
        if !published {
            done(verb, primary);
        }
    }
}
