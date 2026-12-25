//! `rwv leave`: what a repository is once rwv is out of it, and what it
//! refuses with nothing changed anywhere.

use crate::common;
use crate::common::cli::{describe, refused, run, succeed};
use crate::common::unchanged::{assert_unchanged, everything};
use repoweave::refusal::RefusalKind;
use serde_json::Value;
use std::path::{Path, PathBuf};

const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";
const PROJECT: &str = "projects/proj";

struct Weave {
    of: common::PushWorkspace,
    seat: PathBuf,
}

impl Weave {
    fn root(&self) -> &Path {
        &self.of.workspace
    }

    fn at(&self, repo: &str) -> PathBuf {
        common::under(self.root(), repo)
    }
}

/// Two members and a workweave `seat` with a worktree of each.
fn weave() -> Weave {
    let of = common::build_workspace("proj", &[(APP, "owned"), (LIB, "owned")]);
    common::set_up_lock_driver_committed(of.workspace.join(PROJECT));
    let create = ["workweave", "create", "--project", "proj", "seat"];
    succeed(&create, &of.workspace);
    let beside = of.workspace.parent().unwrap();
    let seat = beside.join(".workweaves").join("proj--seat");
    Weave { of, seat }
}

fn refs(repo: &Path, below: &str) -> String {
    common::git_in(repo, &["for-each-ref", "--format=%(refname)", below])
}

fn stdout(out: &std::process::Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

/// A commit that only an entry of rwv's log has. Another entry has one that is
/// on a branch too.
fn logged(repo: &Path) -> String {
    let commit = |subject: &str, on: &str| {
        let args = ["commit-tree", "HEAD^{tree}", "-p", on, "-m", subject];
        common::git_in(repo, &args)
    };
    let alone = commit("taken back", "HEAD");
    for (name, holds) in [("e1", alone.as_str()), ("e2", "HEAD")] {
        let entry = commit("entry", holds);
        let name = format!("refs/rwv/log/{name}");
        common::git_in(repo, &["update-ref", &name, &entry]);
    }
    alone
}

/// The command `text` prints on a line of its own.
fn printed_line(text: &str, prefix: &str) -> String {
    let mut lines = text.lines().map(str::trim);
    let line = lines.find(|line| line.starts_with(prefix));
    line.unwrap_or_else(|| panic!("no line `{prefix}...` in:\n{text}"))
        .to_owned()
}

fn setting(repo: &Path, key: &str) -> String {
    let args = ["config", "--local", "--get-regexp", &format!("^{key}")];
    let out = common::git().args(args).current_dir(repo).output().unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn a_repository_that_is_left_keeps_its_edits_and_worktrees_and_loses_rwvs_log() {
    let weave = weave();
    let (home, seat) = (weave.at(APP), common::under(&weave.seat, APP));
    let alone = logged(&home);
    logged(&weave.at(LIB));
    let others = refs(&weave.at(LIB), "refs/rwv/log");
    assert!(others.ends_with("refs/rwv/log/e1\nrefs/rwv/log/e2"));
    std::fs::write(seat.join("README"), "edited\n").unwrap();
    let branches = refs(&home, "refs/heads");

    let said = stdout(&succeed(&["leave", APP], weave.root()));

    assert_eq!(refs(&home, "refs/rwv/log"), "", "{said}");
    assert_eq!(refs(&home, "refs/heads"), branches, "{said}");
    assert_eq!(
        common::git_in(&seat, &["status", "--porcelain"]),
        "M README"
    );
    let kept = refs(&home, "refs/rwv/backup");
    common::git_in(&home, &["merge-base", "--is-ancestor", &alone, &kept]);
    assert!(said.contains("restore points stay: "), "{said}");
    assert!(said.contains(&format!("{APP}: 2 checkouts")), "{said}");
    assert_eq!(refs(&weave.at(LIB), "refs/rwv/log"), others);
    assert_ne!(setting(&weave.at(PROJECT), "merge.rwv-lock"), "");
}

#[test]
fn leaving_all_takes_the_weaves_log_and_the_locks_driver_and_leaves_a_users_own() {
    let weave = weave();
    let project = weave.at(PROJECT);
    let name = ["config", "merge.rwv-ours.driver", "my-own %A"];
    common::git_in(&project, &name);
    let own = weave.root().join(".rwv");
    std::fs::create_dir_all(own.join("log")).unwrap();
    std::fs::write(own.join("log/e1"), "not read\n").unwrap();
    std::fs::write(own.join("mine"), "kept\n").unwrap();
    for repo in [APP, LIB, PROJECT] {
        logged(&weave.at(repo));
    }

    let out = succeed(&["leave", "--all", "--json"], weave.root());

    let said: Value = serde_json::from_slice(&out.stdout).unwrap();
    let left = said["repos"].as_array().unwrap();
    let paths: Vec<_> = left
        .iter()
        .map(|repo| repo["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, [APP, LIB, PROJECT]);
    assert_eq!(said["log_removed"], true);
    for repo in [APP, LIB, PROJECT] {
        assert_eq!(refs(&weave.at(repo), "refs/rwv/log"), "");
    }
    assert!(!own.join("log").exists() && own.join("mine").exists());
    assert_eq!(setting(&project, "merge.rwv-lock"), "");
    let others = setting(&project, "merge.rwv-ours");
    assert_eq!(others, "merge.rwv-ours.driver my-own %A\n");
    let kept = left[2]["kept"].to_string();
    assert!(kept.contains("merge.rwv-ours.driver = my-own %A"), "{kept}");

    common::git_in(&project, &["config", "--remove-section", "merge.rwv-ours"]);
    succeed(&["doctor", "--fix"], weave.root());
    assert_ne!(setting(&project, "merge.rwv-lock.driver"), "");
}

#[test]
fn a_workweave_and_a_path_with_no_repository_are_refused() {
    let weave = weave();
    let out = run(&["leave", APP], &weave.seat);
    let said = refused(&out, RefusalKind::WrongCheckoutKind);
    let line = printed_line(&said, "rwv -C ");
    assert!(
        common::run_advised(&line, &weave.seat).status.success(),
        "{line}"
    );

    let out = run(&["leave", "github/acme/none"], weave.root());
    refused(&out, RefusalKind::MissingCanonicalClone);
    assert_eq!(run(&["leave"], weave.root()).status.code(), Some(2));
}

/// The one that refuses is judged with the others, so none of them changes.
#[test]
fn a_repository_that_jj_keeps_inside_its_own_directory_refuses_for_all() {
    let weave = weave();
    logged(&weave.at(APP));
    let store = weave.at(LIB).join(".jj/repo/store");
    let _ = std::fs::remove_dir_all(weave.at(LIB).join(".jj"));
    std::fs::create_dir_all(&store).unwrap();
    std::fs::rename(weave.at(LIB).join(".git"), store.join("git")).unwrap();
    let before = everything(weave.root());

    let out = run(&["leave", APP, LIB], weave.root());

    let said = refused(&out, RefusalKind::RepositoryInsideJj);
    assert!(said.contains("jj git colocation enable"), "{said}");
    assert_unchanged(&before, weave.root(), &describe(&out));
}

/// Give the member a commit in the primary and one in the workweave that
/// conflicts with it.
fn conflicting(weave: &Weave) {
    for (dir, text) in [
        (weave.at(APP), "ours\n"),
        (common::under(&weave.seat, APP), "theirs\n"),
    ] {
        std::fs::write(dir.join("README"), text).unwrap();
        common::git_in(&dir, &["commit", "-q", "-am", text.trim()]);
    }
    succeed(&["lock", "--commit"], weave.root());
}

fn sync_stops(weave: &Weave) {
    let out = run(&["sync"], &weave.seat);
    assert!(!out.status.success(), "a conflict stops it");
}

#[test]
fn an_operation_in_a_workweave_with_one_of_the_checkouts_refuses() {
    let weave = weave();
    conflicting(&weave);
    sync_stops(&weave);
    let before = refs(&weave.at(APP), "refs");

    let out = run(&["leave", APP], weave.root());

    assert!(!out.status.success(), "{}", describe(&out));
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(said.contains("rwv explain op-"), "{said}");
    assert_eq!(refs(&weave.at(APP), "refs"), before);
}

#[cfg(feature = "test-pause")]
#[test]
fn an_operation_that_stops_after_the_judging_refuses_and_nothing_goes() {
    let weave = weave();
    conflicting(&weave);
    logged(&weave.at(LIB));
    let mut leave = common::rwv_std();
    leave.args(["leave", "--all"]).current_dir(weave.root());
    let hold = weave.root().parent().unwrap().join("hold");
    let leave = common::pause::Paused::spawn(leave, "leave-judged", &hold).unwrap();
    sync_stops(&weave);
    let places = [weave.root(), &weave.seat];
    let before = places.map(everything);

    let out = leave.release();

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(
        said.contains("rwv explain op-") && said.contains("Nothing was removed."),
        "{said}"
    );
    for (before, place) in before.iter().zip(places) {
        assert_unchanged(before, place, &said);
    }
    succeed(&["abort"], &weave.seat);
    succeed(&["leave", "--all"], weave.root());
}

#[test]
fn a_checkout_that_waits_on_a_conflict_refuses_and_nothing_goes() {
    let weave = weave();
    let (home, seat) = (weave.at(APP), common::under(&weave.seat, APP));
    logged(&weave.at(LIB));
    let private = common::git_in(&seat, &["rev-parse", "--absolute-git-dir"]);
    let waits = Path::new(&private).join("rwv-waits");
    std::fs::write(&waits, "{}").unwrap();
    common::git_in(&home, &["update-ref", "refs/rwv/waits/seat", "HEAD"]);
    let before = everything(weave.root().parent().unwrap());

    let out = run(&["leave", APP, LIB], weave.root());

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    let named = format!("the checkout at {} stopped on a conflict", seat.display());
    assert!(
        common::says(&said, &named) && said.contains("Nothing was changed."),
        "{said}"
    );
    assert_unchanged(&before, weave.root().parent().unwrap(), &said);
}

/// Without jj, a write that was cut short stands in the checkout as a marker.
#[cfg(all(not(feature = "jj-engine"), feature = "test-pause"))]
#[test]
fn a_write_cut_short_in_a_checkout_refuses_until_it_is_finished() {
    let weave = weave();
    let mut detach = common::rwv_std();
    detach
        .args(["switch", "--detach", "HEAD"])
        .current_dir(weave.root());
    let hold = weave.root().parent().unwrap().join("hold");
    common::pause::Paused::spawn(detach, "detach-moved", &hold)
        .unwrap()
        .kill();
    let marker = weave.at(PROJECT).join(".git/rwv-marker");
    assert!(marker.exists());

    let out = run(&["leave", PROJECT], weave.root());

    assert!(!out.status.success(), "{}", describe(&out));
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(said.contains("Nothing was changed."), "{said}");
    assert!(marker.exists());
    succeed(&["switch", "main"], weave.root());
    succeed(&["leave", PROJECT], weave.root());
}

#[cfg(feature = "jj-engine")]
mod on_jj {
    use super::*;
    use crate::common::jj_command::{commit_at, jj_with_edits, jj_workspace};
    use jj_lib::repo::Repo as _;
    use pollster::FutureExt as _;

    /// `jj commit` in the checkout at `dir`: what it holds becomes a commit on
    /// no branch.
    fn jj_commit(dir: &Path, subject: &str) -> String {
        std::fs::write(dir.join(format!("{subject}.txt")), subject).unwrap();
        let mut made = String::new();
        let name = jj_workspace(dir).workspace_name().to_owned();
        jj_with_edits(dir, |repo| {
            let copy = repo.view().get_wc_commit_id(&name).unwrap().clone();
            let copy = repo.store().get_commit(&copy).unwrap();
            let commit = repo.rewrite_commit(&copy).block_on();
            let commit = commit.set_description(subject);
            let commit = commit.write().block_on().unwrap();
            repo.check_out(name.clone(), &commit).block_on().unwrap();
            made = jj_lib::object_id::ObjectId::hex(commit.id());
        });
        made
    }

    fn has_a_branch(repo: &Path, commit: &str) -> bool {
        let args = ["for-each-ref", "--contains", commit, "refs/heads"];
        !common::git_in(repo, &args).is_empty()
    }

    fn assert_no_jj(weave: &Weave, repo: &str) {
        let home = weave.at(repo);
        assert_eq!(refs(&home, "refs/jj"), "");
        for root in [weave.root(), &weave.seat] {
            let dir = common::under(root, repo);
            assert!(!dir.join(".jj").exists(), "{}", dir.display());
            let git = common::git_in(&dir, &["rev-parse", "--absolute-git-dir"]);
            for at in [PathBuf::from(git), home.join(".git")] {
                for entry in std::fs::read_dir(at).unwrap() {
                    let name = entry.unwrap().file_name();
                    let own = ["rwv-jj-", "rwv-store"];
                    let is_own = own
                        .iter()
                        .any(|own| name.to_string_lossy().starts_with(own));
                    assert!(!is_own, "{name:?}");
                }
            }
        }
    }

    #[test]
    fn a_weave_worked_in_left_and_taken_up_again_has_all_its_work() {
        let weave = weave();
        let (home, seat) = (weave.at(APP), common::under(&weave.seat, APP));
        succeed(&["fetch"], weave.root());
        succeed(&["sync"], &weave.seat);
        assert!(home.join(".jj").exists() && seat.join(".jj").exists());
        let made = jj_commit(&home, "made");
        logged(&home);
        let old = refs(&home, "refs/rwv/log");
        std::fs::write(home.join("README"), "edited\n").unwrap();

        let said = stdout(&succeed(&["leave", "--all"], weave.root()));

        assert!(has_a_branch(&home, &made), "{said}");
        assert!(
            said.contains(&format!("branch kept-{} made", &made[..12])),
            "{said}"
        );
        for repo in [APP, LIB, PROJECT] {
            assert_no_jj(&weave, repo);
        }
        for dir in [&home, &seat] {
            let gone = format!("{} is removed", dir.join(".jj").display());
            assert!(common::says(&said, &gone), "{gone}\n{said}");
        }
        assert!(
            said.contains("jj's log of operations went with it"),
            "{said}"
        );
        assert_eq!(
            common::git_in(&home, &["status", "--porcelain"]),
            "M README"
        );

        // It names the commit that is not in the lock yet, and exits 1 for it.
        run(&["doctor", "--fix"], weave.root());
        let create = ["workweave", "create", "--project", "proj", "other"];
        succeed(&create, weave.root());
        assert!(home.join(".jj").exists());
        let new = refs(&home, "refs/rwv/log");
        assert!(
            old.lines().all(|entry| !new.contains(entry)),
            "an old entry is back: {old}\n{new}"
        );
        assert_eq!(
            common::git_in(&home, &["status", "--porcelain"]),
            "M README"
        );
        let repo = jj_workspace(&home).load_at_head().block_on().unwrap();
        assert_eq!(commit_at(repo.as_ref(), &made).description(), "made");
        let again = stdout(&succeed(&["leave", APP], weave.root()));
        assert!(!again.contains("branch kept-"), "{again}");
    }

    /// What an undo would change: each repository's refs, HEAD and files, and
    /// the entries of the log.
    fn state(weave: &Weave) -> Vec<String> {
        let mut found = Vec::new();
        for root in [weave.root(), &weave.seat] {
            for repo in [APP, LIB, PROJECT] {
                let dir = common::under(root, repo);
                found.push(common::git_in(&dir, &["for-each-ref"]));
                found.push(common::git_in(&dir, &["rev-parse", "HEAD"]));
                found.push(common::git_in(&dir, &["status", "--porcelain"]));
            }
        }
        found.extend(entries(weave));
        found
    }

    fn entries(weave: &Weave) -> Vec<String> {
        let log = std::fs::read_dir(weave.root().join(".rwv/log")).unwrap();
        let names = log.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut ids: Vec<_> = names
            .filter_map(|name| name.strip_suffix(".json").map(str::to_owned))
            .collect();
        ids.sort();
        ids
    }

    /// A landing of a commit to the member, and its entry of the log.
    fn landed(weave: &Weave) -> String {
        let seat = common::under(&weave.seat, APP);
        std::fs::write(seat.join("two"), "two\n").unwrap();
        common::git_in(&seat, &["add", "."]);
        common::git_in(&seat, &["commit", "-q", "-m", "two"]);
        succeed(&["land"], &weave.seat);
        assert!(weave.at(APP).join("two").exists());
        entries(weave).pop().unwrap()
    }

    fn assert_not_undone(weave: &Weave, from: &Path, undo: &[&str], when: &str) {
        let before = state(weave);
        let said = refused(&run(undo, from), RefusalKind::UndoBlocked);
        assert!(
            said.contains(&format!("{APP}: ")) && said.contains("has left rwv"),
            "{when}: {said}"
        );
        assert_eq!(state(weave), before, "{when}: {said}");
    }

    #[test]
    fn undo_refuses_an_entry_of_a_repository_that_left_and_still_does_once_it_is_taken_up_again() {
        let weave = weave();
        let entry = landed(&weave);
        succeed(&["undo", &entry, "--dry-run"], weave.root());

        succeed(&["leave", APP], weave.root());

        assert_not_undone(&weave, &weave.seat, &["undo"], "left");
        assert_not_undone(&weave, weave.root(), &["undo", &entry], "left");
        let create = ["workweave", "create", "--project", "proj", "other"];
        succeed(&create, weave.root());
        assert!(weave.at(APP).join(".jj").exists());
        assert_not_undone(&weave, weave.root(), &["undo", &entry], "taken up again");
    }

    #[cfg(feature = "test-pause")]
    #[test]
    fn undo_refuses_beside_a_leave_killed_before_jjs_store_went() {
        let weave = weave();
        let entry = landed(&weave);
        let mut leave = common::rwv_std();
        leave.args(["leave", APP]).current_dir(weave.root());
        let hold = weave.root().parent().unwrap().join("hold");
        common::pause::Paused::spawn(leave, "leave-released", &hold)
            .unwrap()
            .kill();
        assert!(weave.at(APP).join(".jj").exists());

        assert_not_undone(&weave, weave.root(), &["undo", &entry], "killed");

        succeed(&["leave", APP], weave.root());
        assert_no_jj(&weave, APP);
        assert_not_undone(&weave, weave.root(), &["undo", &entry], "finished");
    }

    /// `verb`, run in the workweave and held at `step` of its write to `at`.
    #[cfg(feature = "test-pause")]
    fn held(weave: &Weave, verb: &[&str], at: &Path, step: &str) -> common::pause::Paused {
        let mut cmd = common::rwv_std();
        cmd.args(verb)
            .current_dir(&weave.seat)
            .env("RWV_TEST_PAUSE_IN", at);
        let hold = weave.root().parent().unwrap().join("hold");
        common::pause::Paused::spawn(cmd, step, &hold).unwrap_or_else(|e| panic!("{e}"))
    }

    /// The branch of the member in the workweave moved there by jj, run in the
    /// primary, one commit on from where its files stand.
    #[cfg(feature = "test-pause")]
    fn moved_by_jj(weave: &Weave) -> PathBuf {
        let (home, seat) = (weave.at(APP), common::under(&weave.seat, APP));
        for (dir, file) in [(&home, "ahead"), (&seat, "two")] {
            std::fs::write(dir.join(file), file).unwrap();
            common::git_in(dir, &["add", "."]);
            common::git_in(dir, &["commit", "-q", "-m", file]);
        }
        succeed(&["lock", "--commit"], weave.root());
        succeed(&["lock", "--commit"], &weave.seat);
        let at = |dir: &Path| common::git_in(dir, &["rev-parse", "HEAD"]);
        crate::common::jj_command::rebase(&home, &at(&seat), &at(&home));
        assert!(!seat.join("ahead").exists());
        seat
    }

    /// `cmd`, once it says that it waits for a store another rwv holds, and all
    /// it goes on to say.
    #[cfg(feature = "test-pause")]
    fn waiting(mut cmd: std::process::Command) -> (std::process::Child, impl std::io::Read) {
        use std::io::{BufRead as _, BufReader};
        cmd.stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let mut said = BufReader::new(child.stderr.take().unwrap());
        let mut so_far = String::new();
        while !so_far.contains("rwv: waiting for") {
            let read = said.read_line(&mut so_far).unwrap();
            assert_ne!(read, 0, "it did not wait: {so_far}");
        }
        (child, said)
    }

    #[cfg(feature = "test-pause")]
    fn succeeds((mut child, mut said): (std::process::Child, impl std::io::Read)) {
        let mut rest = String::new();
        said.read_to_string(&mut rest).unwrap();
        assert!(child.wait().unwrap().success(), "{rest}");
    }

    #[cfg(feature = "test-pause")]
    #[test]
    fn no_other_rwv_writes_to_a_repository_while_it_is_being_left() {
        let named = &["leave", APP, LIB, PROJECT][..];
        for (point, leaves) in [
            ("leave-held", &["leave", "--all"][..]),
            ("leave-released", named),
        ] {
            let weave = weave();
            let home = weave.at(APP);
            std::fs::write(home.join("README"), "two\n").unwrap();
            common::git_in(&home, &["commit", "-q", "-am", "two"]);
            let mut leave = common::rwv_std();
            leave.args(leaves).current_dir(weave.root());
            let hold = weave.root().parent().unwrap().join("hold");
            let leave = common::pause::Paused::spawn(leave, point, &hold).unwrap();
            let mut other = common::rwv_std();
            other.args(["lock", "--commit"]).current_dir(weave.root());
            let other = waiting(other);

            let out = leave.release();

            assert!(out.status.success(), "{point}: {}", describe(&out));
            succeeds(other);
            let log = weave.root().join(".rwv/log");
            let read = |file: std::io::Result<std::fs::DirEntry>| {
                std::fs::read_to_string(file.unwrap().path()).unwrap()
            };
            let entries: Vec<_> = std::fs::read_dir(log).unwrap().map(read).collect();
            let locked = entries.iter().filter(|e| e.contains(r#""verb": "lock""#));
            assert_eq!(locked.count(), 1, "{point}: {entries:#?}");
            let is_all = leaves.contains(&"--all");
            assert!(!is_all || entries.len() == 1, "{point}: {entries:#?}");
        }
    }

    #[cfg(feature = "test-pause")]
    #[test]
    fn a_commit_made_after_the_judging_gets_a_branch() {
        let weave = weave();
        let home = weave.at(APP);
        let mut leave = common::rwv_std();
        leave.args(["leave", APP]).current_dir(weave.root());
        let hold = weave.root().parent().unwrap().join("hold");
        let leave = common::pause::Paused::spawn(leave, "leave-judged", &hold).unwrap();
        let made = jj_commit(&home, "made");
        assert!(!has_a_branch(&home, &made));

        let out = leave.release();

        assert!(out.status.success(), "{}", describe(&out));
        assert!(has_a_branch(&home, &made), "{}", describe(&out));
        assert_no_jj(&weave, APP);
    }

    #[cfg(feature = "test-pause")]
    #[test]
    fn a_leave_waits_for_the_verb_that_holds_a_repositorys_store() {
        let weave = weave();
        let seat = moved_by_jj(&weave);
        let writer = held(&weave, &["doctor", "--fix"], &seat, "store-files");
        let mut leave = common::rwv_std();
        leave.args(["leave", APP]).current_dir(weave.root());
        let waits = weave.root().parent().unwrap().join("waits");
        let leave = common::pause::Paused::spawn(leave, "store-waited-for", &waits).unwrap();
        assert!(weave.at(APP).join(".jj").exists());

        writer.release();
        let out = leave.release();

        assert!(out.status.success(), "{}", describe(&out));
        assert_no_jj(&weave, APP);
        assert!(seat.join("ahead").exists());
        assert_eq!(common::git_in(&seat, &["status", "--porcelain"]), "");
    }

    #[cfg(feature = "test-pause")]
    #[test]
    fn a_verb_that_looks_at_a_repository_being_left_leaves_no_file_there() {
        let weave = weave();
        let beside = weave.root().parent().unwrap();
        let mut leave = common::rwv_std();
        leave.args(["leave", APP]).current_dir(weave.root());
        let hold = beside.join("hold");
        let leave = common::pause::Paused::spawn(leave, "leave-held", &hold).unwrap();
        let mut looks = common::rwv_std();
        looks.arg("lock").current_dir(weave.root());
        let looked = beside.join("looked");
        let looks = common::pause::Paused::spawn(looks, "store-looked-at", &looked).unwrap();

        let left = leave.release();
        let out = looks.release();

        assert!(left.status.success(), "{}", describe(&left));
        assert!(out.status.success(), "{}", describe(&out));
        assert_no_jj(&weave, APP);
    }

    #[cfg(feature = "test-pause")]
    #[test]
    fn a_verb_the_log_has_open_refuses_until_it_is_ended() {
        let weave = weave();
        let (home, seat) = (weave.at(APP), common::under(&weave.seat, APP));
        std::fs::write(seat.join("two"), "two").unwrap();
        common::git_in(&seat, &["add", "."]);
        common::git_in(&seat, &["commit", "-q", "-m", "two"]);
        let project = common::under(&weave.seat, PROJECT);
        let lock = held(&weave, &["lock", "--commit"], &project, "store-noted");

        let out = run(&["leave", LIB], weave.root());
        let said = refused(&out, RefusalKind::UnfinishedVerb);
        assert!(said.contains("still running"), "{said}");
        lock.kill();
        let before = refs(&home, "refs");
        let out = run(&["leave", APP, LIB], weave.root());
        let said = refused(&out, RefusalKind::UnfinishedVerb);
        assert!(said.contains("Nothing was changed."), "{said}");
        assert_eq!(refs(&home, "refs"), before);

        let line = printed_line(&said, "rwv undo ");
        let out = common::run_advised(&line, weave.root());
        assert!(out.status.success(), "{line}\n{}", describe(&out));
        let torn = weave.root().join(".rwv/log/torn.json");
        std::fs::write(&torn, "{").unwrap();
        let out = run(&["leave", LIB], weave.root());
        refused(&out, RefusalKind::UnreadableLogEntry);
        std::fs::remove_file(&torn).unwrap();
        succeed(&["leave", "--all"], weave.root());
    }

    #[cfg(feature = "test-pause")]
    #[test]
    fn a_write_that_cannot_be_ended_holds_the_leave_up_until_it_is_given_up() {
        let weave = weave();
        let seat = moved_by_jj(&weave);
        held(&weave, &["doctor", "--fix"], &seat, "store-marked").kill();
        let home = weave.at(APP);
        std::fs::write(home.join(".git/rwv-store-writing"), "{").unwrap();

        let out = run(&["leave", APP, LIB], weave.root());
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success(), "{said}");
        assert!(said.contains("nothing was removed"), "{said}");
        assert!(home.join(".jj").exists() && home.join(".git/rwv-store-writing").exists());

        let line = common::advised_command(&said, "rwv doctor ");
        let out = common::run_advised(&line, weave.root());
        let gave_up = describe(&out);
        assert!(gave_up.contains("It is given up"), "{line}\n{gave_up}");
        let said = stdout(&succeed(&["leave", APP, LIB], weave.root()));

        let given_up = home.join(".git/rwv-store-given-up");
        assert!(given_up.join("1/rwv-store-writing").exists());
        assert!(said.contains("rwv-store-given-up stays: "), "{said}");
        assert!(!home.join(".jj").exists());
    }

    #[cfg(feature = "test-pause")]
    #[test]
    fn a_leave_killed_anywhere_has_lost_nothing_and_the_next_finishes_it() {
        use crate::common::pause::Paused;
        let points = [
            "leave-taken-in",
            "leave-held",
            "leave-released",
            "leave-jj-aside",
            "leave-store-gone",
        ];
        for point in points {
            let weave = weave();
            let home = weave.at(APP);
            succeed(&["fetch"], weave.root());
            succeed(&["sync"], &weave.seat);
            let made = jj_commit(&home, "made");
            let alone = logged(&home);
            let mut leave = common::rwv_std();
            leave.args(["leave", "--all"]).current_dir(weave.root());
            let hold = weave.root().parent().unwrap().join("hold");
            Paused::spawn(leave, point, &hold).unwrap().kill();

            if point == "leave-released" {
                assert_eq!(refs(&home, "refs/rwv/log"), "", "the log's refs go first");
            }
            let gone = !home.join(".jj").exists();
            if gone {
                assert!(has_a_branch(&home, &made), "{point}");
                assert_eq!(refs(&home, "refs/rwv/log"), "", "{point}");
            } else {
                assert_eq!(
                    refs(&home, "refs/jj/keep").is_empty(),
                    point == "leave-released"
                );
            }
            common::git_in(&home, &["cat-file", "-e", &made]);

            let said = stdout(&succeed(&["leave", "--all"], weave.root()));

            assert!(has_a_branch(&home, &made), "{point}\n{said}");
            assert_eq!(refs(&home, "refs/rwv/log"), "", "{point}\n{said}");
            let kept = refs(&home, "refs/rwv/backup");
            common::git_in(&home, &["merge-base", "--is-ancestor", &alone, &kept]);
            for repo in [APP, LIB, PROJECT] {
                assert_no_jj(&weave, repo);
            }
        }
    }
}

/// Put a link at `at` in `ours` to what `theirs` has there.
fn lead_to(ours: &Weave, theirs: &Weave, at: &str) -> PathBuf {
    let link = ours.at(at);
    std::fs::rename(&link, ours.root().with_file_name("moved")).unwrap();
    let to = repoweave::symlink::LinkTarget::Directory;
    repoweave::symlink::create(&theirs.at(at), &link, to).unwrap();
    link
}

/// What stands in the weave and its workweave, a line of rwv's log among it.
fn all_of(weave: &Weave) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    everything(weave.root().parent().unwrap())
}

#[test]
fn a_repository_behind_a_link_into_another_weave_is_not_left() {
    for at in ["github", "github/acme", LIB, PROJECT] {
        let (ours, theirs) = (weave(), weave());
        logged(&theirs.at(LIB));
        logged(&theirs.at(PROJECT));
        let link = lead_to(&ours, &theirs, at);
        let before = all_of(&theirs);
        let named = if at == PROJECT { PROJECT } else { LIB };

        let out = run(&["leave", named], ours.root());

        let said = refused(&out, RefusalKind::SharedCloneReferenced);
        assert!(common::names_path(&said, &link), "{at}: {said}");
        assert!(common::names_path(&said, theirs.root()), "{at}: {said}");
        assert_unchanged(&before, theirs.root().parent().unwrap(), &said);

        let out = run(&["leave", "--all", "--json"], ours.root());

        assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
        let said: Value = serde_json::from_slice(&out.stdout).unwrap();
        let paths = |of: &str| -> Vec<String> {
            let repos = said[of].as_array().unwrap().iter();
            repos
                .map(|repo| repo["path"].as_str().unwrap().to_owned())
                .collect()
        };
        let (theirs_stay, ours_go): (Vec<_>, Vec<_>) = [APP, LIB, PROJECT]
            .into_iter()
            .partition(|repo| *repo == at || repo.starts_with(&format!("{at}/")));
        assert_eq!(paths("not_left"), theirs_stay, "{at}: {said}");
        assert_eq!(paths("repos"), ours_go, "{at}: {said}");
        assert_unchanged(&before, theirs.root().parent().unwrap(), &said.to_string());

        succeed(&["leave", named], theirs.root());
        assert_eq!(refs(&theirs.at(named), "refs/rwv/log"), "", "{at}");
    }
}

#[test]
fn a_repository_of_this_weave_alone_on_another_disk_is_left() {
    let weave = weave();
    let (link, disk) = (weave.at("github"), weave.root().with_file_name("disk"));
    std::fs::rename(&link, &disk).unwrap();
    repoweave::symlink::create(&disk, &link, repoweave::symlink::LinkTarget::Directory).unwrap();
    logged(&weave.at(LIB));

    succeed(&["leave", LIB], weave.root());

    assert_eq!(refs(&weave.at(LIB), "refs/rwv/log"), "");
}
