//! Each verb's common path from end to end, on whichever engine the build
//! runs. Where that is jj, git may only carry what `src/jj/by_git.rs` lists.

use crate::common::cli::describe;
use crate::common::{self, git_in, ENGINE};
use std::path::{Path, PathBuf};

const LIB: &str = "github/acme/lib";
const APP: &str = "github/acme/app";
const PROJECT: &str = "projects/proj";

/// What a git run for the jj engine may be asked: the network, the making of a
/// repository or a checkout, and reads.
const LEFT_TO_GIT: [&str; 15] = [
    "clone",
    "config",
    "fetch",
    "for-each-ref",
    "init",
    "ls-files",
    "ls-remote",
    "merge-base",
    "push",
    "remote",
    "rev-parse",
    "symbolic-ref",
    "var",
    "version",
    "worktree",
];

struct Weave {
    _w: common::PushWorkspace,
    primary: PathBuf,
    seat: PathBuf,
    lib_remote: PathBuf,
    project_remote: PathBuf,
}

fn weave() -> Weave {
    let w = common::build_workspace("proj", &[(LIB, "owned"), (APP, "owned")]);
    let primary = w.workspace.clone();
    common::set_up_lock_driver_committed(primary.join(PROJECT));
    let seat = primary.parent().unwrap().join(".workweaves/proj--seat");
    let lib_remote = w.manifest_bares[0].1.clone();
    let project_remote = w.project_bare.clone();
    let weave = Weave {
        _w: w,
        primary,
        seat,
        lib_remote,
        project_remote,
    };
    weave.rwv(
        &weave.primary,
        &["workweave", "create", "--project", "proj", "seat"],
    );
    weave
}

impl Weave {
    fn run(&self, dir: &Path, args: &[&str]) -> (bool, String) {
        let trace = self.primary.parent().unwrap().join("git-trace");
        let _ = std::fs::remove_file(&trace);
        let out = common::rwv()
            .args(args)
            .env("RWV_TEST_GIT_TRACE", &trace)
            .current_dir(dir)
            .output()
            .unwrap();
        if ENGINE == "jj" {
            let asked = std::fs::read_to_string(&trace).unwrap_or_default();
            let beyond: Vec<&str> = asked
                .lines()
                .filter(|line| {
                    let ran = line.split('\t').next_back().unwrap_or_default();
                    let verb = ran.split(' ').next().unwrap_or_default();
                    !LEFT_TO_GIT.contains(&verb)
                })
                .collect();
            assert!(beyond.is_empty(), "rwv {args:?} had git run {beyond:#?}");
        }
        (out.status.success(), describe(&out))
    }

    fn rwv(&self, dir: &Path, args: &[&str]) -> String {
        let (ran, said) = self.run(dir, args);
        assert!(ran, "rwv {args:?}: {said}");
        said
    }

    fn stops(&self, dir: &Path, args: &[&str]) -> String {
        let (ran, said) = self.run(dir, args);
        assert!(!ran, "rwv {args:?}: {said}");
        said
    }
}

fn save(repo: &Path, file: &str, text: &str) {
    std::fs::write(repo.join(file), text).unwrap();
    git_in(repo, &["add", file]);
    git_in(repo, &["commit", "-q", "-m", &format!("write {file}")]);
}

fn read(repo: &Path, file: &str) -> String {
    std::fs::read_to_string(repo.join(file)).unwrap()
}

/// `repo` stands on `branch`, whose files and next commit are its tip's.
fn clean_on(repo: &Path, branch: &str) {
    common::assert_on_branch(repo, branch);
    assert_eq!(git_in(repo, &["status", "--porcelain"]), "", "{repo:?}");
    git_in(repo, &["fsck", "--no-dangling", "--no-reflogs"]);
}

fn head(repo: &Path) -> String {
    git_in(repo, &["rev-parse", "HEAD"])
}

fn branches(repo: &Path) -> String {
    let listed = ["for-each-ref", "--format=%(refname:short)", "refs/heads/"];
    git_in(repo, &listed)
}

/// The commits in `range`, newest first, by subject.
fn subjects(repo: &Path, range: &str) -> Vec<String> {
    let log = git_in(repo, &["log", "--format=%s", range]);
    log.lines().map(str::to_owned).collect()
}

#[test]
fn a_sync_rebases_the_seats_commits_onto_the_targets_and_relocks() {
    let w = weave();
    let (ours, theirs) = (w.seat.join(LIB), w.primary.join(LIB));
    save(&ours, "ours", "1");
    save(&ours, "ours", "2");
    save(&theirs, "theirs", "1");
    w.rwv(&w.primary, &["lock", "--commit"]);
    w.rwv(&w.seat, &["sync"]);
    assert_eq!(subjects(&ours, "main..HEAD"), ["write ours", "write ours"]);
    assert_eq!(
        (read(&ours, "ours"), read(&ours, "theirs")),
        ("2".into(), "1".into())
    );
    clean_on(&ours, "proj--seat");
    clean_on(&w.seat.join(PROJECT), "proj--seat");
    let lock = read(&w.seat.join(PROJECT), "rwv.lock");
    assert!(lock.contains(&head(&ours)), "{lock}");
}

#[test]
fn a_sync_stopped_on_a_conflict_is_continued_and_another_aborted() {
    let w = weave();
    let (ours, theirs) = (w.seat.join(LIB), w.primary.join(LIB));
    for run in ["continued", "aborted"] {
        save(&ours, "shared", &format!("ours, {run}"));
        save(&theirs, "shared", &format!("theirs, {run}"));
        w.rwv(&w.primary, &["lock", "--commit"]);
        let before = head(&ours);
        let said = w.stops(&w.seat, &["sync"]);
        assert!(said.contains("shared"), "{said}");
        if run == "aborted" {
            w.rwv(&w.seat, &["abort"]);
            assert_eq!(head(&ours), before);
            assert_eq!(read(&ours, "shared"), "ours, aborted");
        } else {
            std::fs::write(ours.join("shared"), "both").unwrap();
            git_in(&ours, &["add", "shared"]);
            w.rwv(&w.seat, &["sync", "--continue"]);
            assert_eq!(subjects(&ours, "main..HEAD"), ["write shared"]);
            assert_eq!(read(&ours, "shared"), "both");
        }
        clean_on(&ours, "proj--seat");
    }
}

#[test]
fn a_fetch_takes_new_branches_and_drops_gone_ones_and_moves_no_checkout() {
    let w = weave();
    let lib = w.primary.join(LIB);
    let before = head(&lib);
    let other = w.primary.parent().unwrap().join("other");
    let (from, to) = (w.lib_remote.to_str().unwrap(), other.to_str().unwrap());
    git_in(&w.primary, &["clone", "-q", from, to]);
    save(&other, "upstream", "1");
    git_in(&other, &["push", "-q", "origin", "HEAD:main", "HEAD:topic"]);
    w.rwv(&w.primary, &["fetch"]);
    for branch in ["origin/main", "origin/topic"] {
        assert_eq!(git_in(&lib, &["rev-parse", branch]), head(&other));
    }
    git_in(&other, &["push", "-q", "origin", ":topic"]);
    w.rwv(&w.primary, &["fetch"]);
    assert_eq!(
        git_in(&lib, &["branch", "-r", "--list", "origin/topic"]),
        ""
    );
    assert_eq!(head(&lib), before);
    clean_on(&lib, "main");

    w.rwv(&w.primary, &["update", "--remote", "--commit"]);
    assert_eq!(head(&lib), head(&other));
    assert_eq!(read(&lib, "upstream"), "1");
    clean_on(&lib, "main");
}

#[test]
fn a_push_publishes_the_members_the_project_and_the_records() {
    let w = weave();
    let (lib, project) = (w.primary.join(LIB), w.primary.join(PROJECT));
    save(&lib, "mine", "1");
    w.rwv(&w.primary, &["lock", "--commit"]);
    w.rwv(&w.primary, &["push"]);
    for (repo, remote) in [(&lib, &w.lib_remote), (&project, &w.project_remote)] {
        assert_eq!(git_in(remote, &["rev-parse", "main"]), head(repo));
        assert_eq!(git_in(repo, &["rev-parse", "origin/main"]), head(repo));
        clean_on(repo, "main");
    }
    assert!(branches(&w.project_remote).contains("rwv-records"));
}

#[test]
fn a_branch_is_created_switched_from_and_deleted_and_its_commits_kept() {
    let w = weave();
    let lib = w.primary.join(LIB);
    w.rwv(&w.primary, &["branch", "create", "topic"]);
    clean_on(&lib, "topic");
    save(&lib, "new", "1");
    let made = head(&lib);
    w.rwv(&w.primary, &["switch", "main"]);
    assert!(!lib.join("new").exists());
    clean_on(&lib, "main");

    let said = w.stops(&w.primary, &["branch", "delete", "topic"]);
    assert!(said.contains("--discard-unlanded"), "{said}");
    assert_eq!(git_in(&lib, &["rev-parse", "topic"]), made);
    w.rwv(
        &w.primary,
        &["branch", "delete", "topic", "--discard-unlanded"],
    );
    for repo in [LIB, APP, PROJECT] {
        let left = branches(&w.primary.join(repo));
        assert!(!left.contains("topic"), "{repo}: {left}");
    }
    let kept = w.rwv(&w.primary, &["restore-point", "list"]);
    assert!(kept.contains(&made[..12]), "{kept}");
}

#[test]
fn a_branch_rename_carries_every_repo_and_the_record() {
    let w = weave();
    w.rwv(&w.seat, &["branch", "rename", "better"]);
    for repo in [LIB, APP, PROJECT] {
        clean_on(&w.seat.join(repo), "better");
        let left = branches(&w.primary.join(repo));
        assert!(!left.contains("proj--seat"), "{repo}: {left}");
    }
    let listed = w.rwv(&w.seat, &["branch", "list"]);
    assert!(listed.contains("better"), "{listed}");
    assert!(!listed.contains("proj--seat"), "{listed}");
}

#[test]
fn a_workweave_is_made_with_its_files_and_deleted_with_its_branches() {
    let w = weave();
    for repo in [LIB, APP, PROJECT] {
        let (here, there) = (w.seat.join(repo), w.primary.join(repo));
        clean_on(&here, "proj--seat");
        assert_eq!(head(&here), head(&there));
    }
    w.rwv(
        &w.primary,
        &["workweave", "delete", "--project", "proj", "seat"],
    );
    assert!(!w.seat.exists());
    for repo in [LIB, APP, PROJECT] {
        let clone = w.primary.join(repo);
        assert!(!branches(&clone).contains("proj--seat"), "{repo}");
        let registered = git_in(&clone, &["worktree", "list", "--porcelain"]);
        assert_eq!(registered.matches("worktree ").count(), 1, "{registered}");
    }
}

#[test]
fn a_cherry_pick_copies_another_features_commits_and_one_that_stops_is_aborted_or_continued() {
    let w = weave();
    w.rwv(
        &w.primary,
        &["workweave", "create", "--project", "proj", "two"],
    );
    let two = w.primary.parent().unwrap().join(".workweaves/proj--two");
    let (from, to) = (w.seat.join(LIB), two.join(LIB));
    save(&from, "picked", "1");
    w.rwv(&w.seat, &["lock", "--commit"]);
    save(&to, "own", "1");
    w.rwv(&two, &["lock", "--commit"]);
    w.rwv(&two, &["cherry-pick", "proj--seat"]);
    assert_eq!(subjects(&to, "main..HEAD"), ["write picked", "write own"]);
    clean_on(&to, "proj--two");

    save(&from, "own", "theirs");
    w.rwv(&w.seat, &["lock", "--commit"]);
    let before = head(&to);
    w.stops(&two, &["cherry-pick", "proj--seat"]);
    w.rwv(&two, &["abort"]);
    assert_eq!((head(&to), read(&to, "own")), (before, "1".into()));
    clean_on(&to, "proj--two");

    w.stops(&two, &["cherry-pick", "proj--seat"]);
    std::fs::write(to.join("own"), "both").unwrap();
    git_in(&to, &["add", "own"]);
    w.rwv(&two, &["cherry-pick", "--continue"]);
    assert_eq!(read(&to, "own"), "both");
    assert_eq!(subjects(&to, "main..HEAD").len(), 3);
    clean_on(&to, "proj--two");
}

#[test]
fn a_doctor_makes_a_missing_checkout_again_and_then_finds_nothing() {
    let w = weave();
    let lib = w.seat.join(LIB);
    save(&lib, "mine", "1");
    w.rwv(&w.seat, &["lock", "--commit"]);
    let before = head(&lib);
    let findings = common::doctor_findings(&w.primary);
    std::fs::remove_dir_all(&lib).unwrap();
    let (_, said) = w.run(&w.primary, &["doctor", "--all"]);
    assert!(said.contains("workweave-drift/missing"), "{said}");
    w.run(&w.primary, &["doctor", "--all", "--fix"]);
    assert_eq!((head(&lib), read(&lib, "mine")), (before, "1".into()));
    clean_on(&lib, "proj--seat");
    common::assert_no_new_findings(&w.primary, &findings);
}

#[test]
fn a_restore_point_an_abort_kept_is_shown_restored_and_dropped() {
    let w = weave();
    let (ours, theirs) = (w.seat.join(LIB), w.primary.join(LIB));
    save(&ours, "shared", "ours");
    save(&theirs, "shared", "theirs");
    w.rwv(&w.primary, &["lock", "--commit"]);
    w.stops(&w.seat, &["sync"]);
    std::fs::write(ours.join("shared"), "half done").unwrap();
    w.rwv(&w.seat, &["abort"]);
    assert_eq!(read(&ours, "shared"), "ours");

    let name = "proj--seat/aborted-working-copy";
    let listed = w.rwv(&w.seat, &["restore-point", "list"]);
    assert!(listed.contains(name), "{listed}");
    let shown = w.rwv(&w.seat, &["restore-point", "show", LIB, name]);
    assert!(shown.contains("shared"), "{shown}");
    let at = head(&ours);
    w.rwv(&w.seat, &["restore-point", "restore", LIB, name]);
    assert_eq!(
        (head(&ours), read(&ours, "shared")),
        (at, "half done".into())
    );
    w.rwv(&w.seat, &["restore-point", "drop", LIB, "--all"]);
    let listed = w.rwv(&w.seat, &["restore-point", "list"]);
    assert!(listed.contains("no restore points"), "{listed}");
}
