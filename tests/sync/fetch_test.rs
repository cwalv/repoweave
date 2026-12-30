//! `rwv fetch`: the pruning fetch moves remote-tracking branches and nothing
//! else, keeps the tip a rewrite dropped, and runs one fetch at a time per
//! object store.

use serde_json::Value;
use std::path::PathBuf;

use crate::common;

const MEMBER: &str = "github/example/server";
const PROJECT: &str = "web-app";

struct Weave {
    _root: tempfile::TempDir,
    #[cfg(feature = "test-pause")]
    parent: PathBuf,
    primary: PathBuf,
    forge: PathBuf,
}

impl Weave {
    fn member(&self) -> PathBuf {
        self.primary.join(MEMBER)
    }

    fn project(&self) -> PathBuf {
        self.primary.join("projects").join(PROJECT)
    }

    fn git_member(&self, args: &[&str]) -> String {
        common::git_in(self.member(), args)
    }

    fn forge_git(&self, args: &[&str]) -> String {
        common::git_in(&self.forge, args)
    }

    /// A colleague adds a commit on `branch` of the member's origin, creating
    /// the branch from `main` when the origin lacks it.
    fn forge_commit(&self, branch: &str, file: &str) -> String {
        self.forge_git(&["fetch", "--quiet", "origin"]);
        let remote = format!("origin/{branch}");
        if self
            .forge_git(&["branch", "--list", "--remotes", &remote])
            .is_empty()
        {
            self.forge_git(&["switch", "-C", branch, "origin/main"]);
        } else {
            self.forge_git(&["switch", "-C", branch, &remote]);
        }
        std::fs::write(self.forge.join(file), file).unwrap();
        self.forge_git(&["add", file]);
        self.forge_git(&["commit", "-m", file]);
        self.forge_git(&["push", "origin", branch]);
        self.forge_git(&["rev-parse", "HEAD"])
    }

    /// A colleague replaces `branch`'s tip on the origin with another commit
    /// and force-pushes it.
    fn forge_rewrite_tip(&self, branch: &str, file: &str) -> String {
        self.forge_git(&["fetch", "--quiet", "origin"]);
        self.forge_git(&["switch", "-C", branch, &format!("origin/{branch}")]);
        self.forge_git(&["reset", "--hard", "HEAD~1"]);
        std::fs::write(self.forge.join(file), file).unwrap();
        self.forge_git(&["add", file]);
        self.forge_git(&["commit", "-m", file]);
        self.forge_git(&["push", "--force", "origin", branch]);
        self.forge_git(&["rev-parse", "HEAD"])
    }

    fn rwv(&self, args: &[&str]) -> std::process::Output {
        common::rwv()
            .args(args)
            .current_dir(&self.primary)
            .output()
            .expect("rwv runs")
    }

    fn superseded(&self) -> String {
        self.git_member(&[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/rwv/backup",
        ])
    }

    /// Everything a fetch must leave alone, as one text.
    fn local_state(&self) -> String {
        let mut text = String::new();
        for dir in [self.member(), self.project()] {
            for args in [
                &["rev-parse", "HEAD"][..],
                &[
                    "for-each-ref",
                    "--format=%(refname) %(objectname)",
                    "refs/heads",
                ][..],
                &["status", "--porcelain"][..],
            ] {
                text.push_str(&common::git_in(&dir, args));
                text.push('\n');
            }
        }
        text.push_str(&std::fs::read_to_string(self.project().join("rwv.lock")).unwrap());
        text
    }
}

fn weave() -> Weave {
    let root = common::tempdir().expect("temp root");
    let parent = root.path().to_path_buf();
    let primary = parent.join("primary");
    let origin = parent.join("origin");
    std::fs::create_dir_all(&origin).unwrap();
    std::fs::create_dir_all(primary.join("github/example")).unwrap();
    std::fs::create_dir_all(primary.join("projects")).unwrap();

    let member_origin = origin.join("server.git");
    let project_origin = origin.join("web-app.git");
    for bare in [&member_origin, &project_origin] {
        common::git_in(
            &origin,
            &["init", "--bare", "-b", "main", &bare.to_string_lossy()],
        );
    }

    let member = primary.join(MEMBER);
    common::git_in(
        &parent,
        &[
            "clone",
            &member_origin.to_string_lossy(),
            &member.to_string_lossy(),
        ],
    );
    std::fs::write(member.join("README.md"), "init\n").unwrap();
    common::git_in(&member, &["add", "."]);
    common::git_in(&member, &["commit", "-m", "initial"]);
    common::git_in(&member, &["push", "origin", "main"]);

    let project = primary.join("projects").join(PROJECT);
    common::git_in(
        &parent,
        &[
            "clone",
            &project_origin.to_string_lossy(),
            &project.to_string_lossy(),
        ],
    );
    let url = common::file_url(&member_origin);
    std::fs::write(
        project.join("rwv.toml"),
        format!(
            "[repositories]\n[repositories.\"{MEMBER}\"]\ntype = \"git\"\nurl = \"{url}\"\n\
             branch = \"main\"\nrole = \"owned\"\n"
        ),
    )
    .unwrap();
    common::fixture_lock_at_remote_tips(&project, &[(MEMBER, &url)]);
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["commit", "-m", "manifest and lock"]);
    common::git_in(&project, &["push", "origin", "main"]);
    std::fs::write(primary.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();

    let forge = parent.join("forge");
    common::git_in(
        &parent,
        &[
            "clone",
            &member_origin.to_string_lossy(),
            &forge.to_string_lossy(),
        ],
    );

    Weave {
        _root: root,
        #[cfg(feature = "test-pause")]
        parent,
        primary,
        forge,
    }
}

fn json(out: &std::process::Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout is not one JSON document ({e}):\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

fn moves_of<'a>(doc: &'a Value, path: &str) -> &'a Vec<Value> {
    doc["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == path)
        .unwrap_or_else(|| panic!("no record for {path} in {doc:#}"))["moved"]
        .as_array()
        .unwrap()
}

/// `fetch` has no `--no-reference`: `--role` is the one spelling that
/// narrows by role, so the second spelling is refused naming it, and fetches
/// nothing.
#[test]
fn fetch_refuses_no_reference_as_an_unknown_argument() {
    let weave = weave();
    let tip = weave.forge_commit("main", "advance.txt");

    let out = weave.rwv(&["fetch", "--no-reference"]);

    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        common::cli::describe(&out)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("`--role` selects the roles to fetch"),
        "{}",
        common::cli::describe(&out)
    );
    assert_ne!(
        weave.git_member(&["rev-parse", "refs/remotes/origin/main"]),
        tip,
        "a refused invocation fetches nothing"
    );
}

#[test]
fn fetch_reports_what_the_remote_advanced_and_moves_no_local_state() {
    let weave = weave();
    let before = weave.local_state();
    let local_main = weave.git_member(&["rev-parse", "main"]);
    let tip = weave.forge_commit("main", "advance.txt");

    let out = weave.rwv(&["fetch"]);

    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(&format!("{MEMBER}: origin/main")) && stdout.contains(&tip[..12]),
        "the advance is reported with the new tip:\n{stdout}"
    );
    assert_eq!(
        weave.git_member(&["rev-parse", "refs/remotes/origin/main"]),
        tip
    );
    assert_eq!(
        weave.git_member(&["rev-parse", "main"]),
        local_main,
        "the local branch stays"
    );
    assert_eq!(weave.local_state(), before, "nothing local moved");
    assert_eq!(weave.superseded(), "", "a fast-forward supersedes nothing");
}

#[test]
fn fetch_keeps_the_old_tip_of_a_rewritten_branch_and_says_it_was_rewritten() {
    let weave = weave();
    let old = weave.forge_commit("feat", "first.txt");
    assert!(weave.rwv(&["fetch"]).status.success());
    let new = weave.forge_rewrite_tip("feat", "second.txt");

    let out = weave.rwv(&["fetch", "--json"]);

    assert!(out.status.success());
    let doc = json(&out);
    let rewritten: Vec<&Value> = moves_of(&doc, MEMBER)
        .iter()
        .filter(|m| m["move"] == "rewritten")
        .collect();
    assert_eq!(rewritten.len(), 1, "{doc:#}");
    assert_eq!(rewritten[0]["branch"], "origin/feat");
    assert_eq!(rewritten[0]["from"], old.as_str());
    assert_eq!(rewritten[0]["to"], new.as_str());
    assert_eq!(
        weave.superseded(),
        format!(
            "refs/rwv/backup/origin/feat/superseded-{} {old}",
            &old[..12]
        ),
        "the old tip is kept as a restore point marked superseded"
    );

    let listed =
        String::from_utf8_lossy(&weave.rwv(&["restore-point", "list"]).stdout).into_owned();
    assert!(
        listed.contains(&format!("origin/feat/superseded-{}", &old[..12]))
            && listed.contains("[superseded]"),
        "{listed}"
    );
    let name = format!("origin/feat/superseded-{}", &old[..12]);
    let dropped = weave.rwv(&["restore-point", "drop", MEMBER, &name]);
    assert!(
        dropped.status.success(),
        "{}",
        common::pause::describe("restore-point drop", &dropped)
    );
    assert_eq!(weave.superseded(), "", "the listed name drops it");
    assert_eq!(
        weave.git_member(&["rev-parse", "refs/remotes/origin/feat"]),
        new
    );

    let text = weave.rwv(&["fetch"]);
    assert!(
        String::from_utf8_lossy(&text.stdout).contains("nothing moved"),
        "a second fetch has nothing to report"
    );
}

#[test]
fn fetch_text_names_a_rewritten_branch() {
    let weave = weave();
    weave.forge_commit("feat", "first.txt");
    assert!(weave.rwv(&["fetch"]).status.success());
    weave.forge_rewrite_tip("feat", "second.txt");

    let out = weave.rwv(&["fetch"]);

    assert!(
        String::from_utf8_lossy(&out.stdout).contains("origin/feat rewritten"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn fetch_records_no_superseded_tip_for_a_branch_the_remote_deleted() {
    let weave = weave();
    weave.forge_commit("feat", "first.txt");
    assert!(weave.rwv(&["fetch"]).status.success());
    weave.forge_git(&["push", "origin", "--delete", "feat"]);

    let out = weave.rwv(&["fetch", "--json"]);

    assert!(out.status.success());
    let doc = json(&out);
    assert!(
        moves_of(&doc, MEMBER)
            .iter()
            .any(|m| m["move"] == "pruned" && m["branch"] == "origin/feat"),
        "{doc:#}"
    );
    assert_eq!(weave.superseded(), "", "a prune supersedes nothing");
    assert_eq!(
        weave.git_member(&["branch", "--list", "--remotes", "origin/feat"]),
        "",
        "the remote-tracking branch is dropped"
    );
}

#[test]
fn fetch_covers_the_project_repo_and_a_selector_narrows_it_to_members() {
    let weave = weave();

    let all = json(&weave.rwv(&["fetch", "--json"]));
    let paths: Vec<&str> = all["repos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, [format!("projects/{PROJECT}"), MEMBER.to_owned()]);

    let narrowed = json(&weave.rwv(&["fetch", "--json", "--repo", MEMBER]));
    let paths: Vec<&str> = narrowed["repos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, [MEMBER]);
}

#[test]
fn fetch_skips_a_member_that_is_not_on_disk_and_succeeds() {
    let weave = weave();
    std::fs::remove_dir_all(weave.member()).unwrap();

    let out = weave.rwv(&["fetch", "--json"]);

    assert!(out.status.success());
    let doc = json(&out);
    let record = doc["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == MEMBER)
        .unwrap();
    assert_eq!(record["status"], "skipped");
    assert!(record["message"].as_str().unwrap().contains("rwv update"));
}

#[test]
fn fetch_leaves_a_repo_unconfirmed_and_exits_one_once_every_repo_was_tried() {
    let weave = weave();
    common::take_offline(weave.member());

    let out = weave.rwv(&["fetch", "--json"]);

    assert_eq!(out.status.code(), Some(1));
    let doc = json(&out);
    let status_of = |path: &str| {
        doc["repos"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["path"] == path)
            .unwrap()["status"]
            .clone()
    };
    assert_eq!(status_of(MEMBER), "unconfirmed");
    assert_eq!(
        status_of(&format!("projects/{PROJECT}")),
        "fetched",
        "the other repos are still tried"
    );
}

#[test]
fn fetch_refuses_arguments_that_belong_to_other_verbs() {
    let weave = weave();
    for flag in ["--frozen", "--dirty", "--allow-non-empty-dir"] {
        let out = weave.rwv(&["fetch", flag]);
        assert_eq!(out.status.code(), Some(2), "{flag}");
    }
    let out = weave.rwv(&["fetch", "file:///elsewhere"]);
    assert_eq!(out.status.code(), Some(1), "fetch takes no source");
    assert!(String::from_utf8_lossy(&out.stderr).contains("`rwv clone <source>`"));
}

#[cfg(feature = "test-pause")]
mod claim {
    use super::*;

    const WAITING: &str = "claim-held";

    /// Returns once `child`, tracing the points it passes to `trace`, has
    /// passed `point`; panics with `ended` if it exits first.
    fn once_traced(
        child: &mut std::process::Child,
        trace: &std::path::Path,
        point: &str,
        ended: &str,
    ) {
        loop {
            if std::fs::read_to_string(trace).is_ok_and(|t| t.lines().any(|line| line == point)) {
                return;
            }
            if let Some(status) = child.try_wait().unwrap() {
                panic!("{ended} ({status})");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// A fetch held under the object store's claim keeps a second fetch into
    /// the same store waiting, and the second goes on once the first lets go.
    #[test]
    fn a_second_fetch_into_one_store_waits_for_the_first_to_finish() {
        let weave = weave();
        let pause_dir = weave.parent.join("pause");
        let mut first = common::rwv_std();
        first
            .args(["fetch", "--repo", MEMBER])
            .current_dir(&weave.primary);
        let held = common::pause::Paused::spawn(first, "fetch-under-claim", &pause_dir)
            .expect("the first fetch is held under the claim");

        let trace = weave.parent.join("second.trace");
        let mut second = common::rwv_std();
        second
            .args(["fetch", "--repo", MEMBER])
            .current_dir(&weave.primary)
            .env("RWV_TEST_PAUSE_TRACE", &trace)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut waiting = second.spawn().expect("the second fetch starts");
        once_traced(
            &mut waiting,
            &trace,
            WAITING,
            "the second fetch ended without waiting while the first held the store",
        );

        let first_out = held.release();
        assert!(first_out.status.success());
        let status = waiting.wait().expect("the second fetch ends");
        assert!(status.success(), "the second fetch proceeds once released");
    }

    /// The pruning fetch of `rwv restore-point prune` is the same fetch: it waits
    /// for one holding the store.
    #[test]
    fn a_backup_prune_waits_for_a_fetch_holding_the_store() {
        let weave = weave();
        let pause_dir = weave.parent.join("pause");
        let mut fetch = common::rwv_std();
        fetch
            .args(["fetch", "--repo", MEMBER])
            .current_dir(&weave.primary);
        let held = common::pause::Paused::spawn(fetch, "fetch-under-claim", &pause_dir)
            .expect("the fetch is held under the claim");

        let trace = weave.parent.join("prune.trace");
        let mut prune = common::rwv_std();
        prune
            .args(["restore-point", "prune"])
            .current_dir(&weave.primary)
            .env("RWV_TEST_PAUSE_TRACE", &trace)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut waiting = prune.spawn().expect("the prune starts");
        once_traced(
            &mut waiting,
            &trace,
            WAITING,
            "the prune ended without waiting while the fetch held the store",
        );

        let fetch_out = held.release();
        assert!(fetch_out.status.success());
        let status = waiting.wait().expect("the prune ends");
        assert!(status.success(), "the prune proceeds once released");
    }

    /// A fetch held under its claim past the claim budget keeps a prune
    /// waiting, the holder's lock showing it runs: the prune proceeds once the
    /// fetch ends, however long it held the store.
    #[test]
    fn a_backup_prune_waits_past_the_budget_for_a_fetch_whose_lock_is_held() {
        let weave = weave();
        let held = fetch_under_claim(&weave, false);

        let trace = weave.parent.join("prune.trace");
        let mut prune = common::rwv_std();
        prune
            .args(["restore-point", "prune"])
            .current_dir(&weave.primary)
            .env("RWV_TEST_PAUSE_TRACE", &trace)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut waiting = prune.spawn().expect("the prune starts");
        once_traced(
            &mut waiting,
            &trace,
            WAITING,
            "the prune ended without waiting while the fetch held the store",
        );
        std::thread::sleep(PAST_THE_BUDGET);
        assert!(
            waiting.try_wait().expect("the prune's status").is_none(),
            "the prune gave up on a holder whose lock is held"
        );

        let fetch_out = held.release();
        assert!(fetch_out.status.success());
        let status = waiting.wait().expect("the prune ends");
        assert!(status.success(), "the prune proceeds once released");
    }

    /// Longer than the claim budget a waiter on a holder nothing shows running
    /// gives up after.
    const PAST_THE_BUDGET: std::time::Duration = std::time::Duration::from_secs(13);

    const NO_LOCKS: &str = "advisory-lock";

    fn fetch_under_claim(weave: &Weave, no_locks: bool) -> common::pause::Paused {
        let mut fetch = common::rwv_std();
        fetch
            .args(["fetch", "--repo", MEMBER])
            .current_dir(&weave.primary);
        if no_locks {
            fetch.env("RWV_TEST_WITHHOLD", NO_LOCKS);
        }
        common::pause::Paused::spawn(fetch, "fetch-under-claim", &weave.parent.join("pause"))
            .expect("the fetch is held under the claim")
    }

    fn claim_file(weave: &Weave) -> PathBuf {
        weave.member().join(".git").join(".rwv-fetch.lock")
    }

    /// The next fetch's output, and whether it waited on a claim another held.
    fn next_fetch(weave: &Weave, no_locks: bool) -> (std::process::Output, bool) {
        let trace = weave.parent.join("next.trace");
        let _ = std::fs::remove_file(&trace);
        let mut next = common::rwv_std();
        next.args(["fetch", "--repo", MEMBER])
            .current_dir(&weave.primary)
            .env("RWV_TEST_PAUSE_TRACE", &trace);
        if no_locks {
            next.env("RWV_TEST_WITHHOLD", NO_LOCKS);
        }
        let out = output_within(next, NEVER_SPUN);
        let waited =
            std::fs::read_to_string(&trace).is_ok_and(|t| t.lines().any(|line| line == WAITING));
        (out, waited)
    }

    /// Far past any wait on a claim: a fetch still running then spins.
    const NEVER_SPUN: std::time::Duration = std::time::Duration::from_secs(120);

    fn output_within(
        mut cmd: std::process::Command,
        bound: std::time::Duration,
    ) -> std::process::Output {
        let mut child = cmd
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("rwv runs");
        let deadline = std::time::Instant::now() + bound;
        while child.try_wait().expect("the fetch's status").is_none() {
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let out = child.wait_with_output().expect("the killed fetch ends");
                panic!(
                    "{}",
                    common::pause::describe("a fetch that neither waited out nor refused", &out)
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        child.wait_with_output().expect("the fetch ends")
    }

    /// Where the filesystem has no advisory locks, the claim of a fetch that
    /// no longer runs, held open by another handle, is taken over, or where
    /// removing it leaves its name standing, refused by name: never spun on.
    #[test]
    fn without_file_locks_a_dead_fetchs_claim_held_open_is_taken_over_or_refused_by_name() {
        let weave = weave();
        let held = fetch_under_claim(&weave, true);
        let pid = held.pid();
        held.kill();
        common::wait_until_gone(pid);
        let open = std::fs::File::open(claim_file(&weave)).expect("the kill leaves the claim");

        let (out, _) = next_fetch(&weave, true);
        drop(open);

        let said = common::pause::describe("fetch", &out);
        if !out.status.success() {
            assert!(said.contains("left its name standing"), "{said}");
            assert!(said.contains(".rwv-fetch.lock"), "{said}");
        }
    }

    /// A fetch killed under the claim leaves its file, and the next fetch
    /// takes it over at once rather than waiting out the budget.
    #[test]
    fn a_killed_fetchs_claim_is_taken_over_by_the_next_fetch() {
        let weave = weave();
        fetch_under_claim(&weave, false).kill();
        assert!(claim_file(&weave).exists(), "the kill leaves the claim");

        let (out, waited) = next_fetch(&weave, false);

        assert!(
            out.status.success(),
            "{}",
            common::pause::describe("fetch", &out)
        );
        assert!(!waited, "the next fetch waited on a claim no one holds");
        assert!(!claim_file(&weave).exists());
    }

    /// Where the filesystem has no advisory locks, a claim naming a process on
    /// this host that no longer runs is taken over all the same.
    #[test]
    fn without_file_locks_a_killed_fetchs_claim_is_taken_over_by_the_next_fetch() {
        let weave = weave();
        fetch_under_claim(&weave, true).kill();
        assert!(claim_file(&weave).exists(), "the kill leaves the claim");

        let (out, waited) = next_fetch(&weave, true);

        assert!(
            out.status.success(),
            "{}",
            common::pause::describe("fetch", &out)
        );
        assert!(!waited, "the next fetch waited on a claim no one holds");
        assert!(!claim_file(&weave).exists());
    }

    /// A power loss leaves a claim that nobody forced to disk with its name and no
    /// text. Where the filesystem has no advisory locks either, no one holds it.
    #[test]
    fn without_file_locks_a_claim_that_lost_its_text_is_taken_over_and_no_ones() {
        let weave = weave();
        for left in ["", "\0\0\0\0"] {
            std::fs::write(claim_file(&weave), left).unwrap();

            let report = doctor(&weave, &[], true);
            let said = common::cli::describe(&report);
            assert!(!said.contains("claim-holder-unreachable"), "{said}");

            let (out, waited) = next_fetch(&weave, true);
            let said = common::pause::describe("fetch", &out);
            assert!(out.status.success(), "{left:?}: {said}");
            assert!(!waited, "the next fetch waited on a claim no one holds");
            assert!(!claim_file(&weave).exists());
        }
    }

    fn doctor(weave: &Weave, args: &[&str], no_locks: bool) -> std::process::Output {
        let mut doctor = common::rwv_std();
        doctor.arg("doctor").args(args).current_dir(&weave.primary);
        if no_locks {
            doctor.env("RWV_TEST_WITHHOLD", NO_LOCKS);
        }
        doctor.output().expect("rwv runs")
    }

    /// Where the filesystem has no advisory locks, a claim held by a process
    /// on another host cannot be shown gone from here: the fetch refuses,
    /// names the holder, and prints the one command that releases it. Doctor
    /// reports the claim and releases it only on that command, and the fetch
    /// then goes on.
    #[test]
    fn without_file_locks_a_claim_from_another_host_is_released_by_the_printed_command() {
        let weave = weave();
        std::fs::write(claim_file(&weave), "pid 1 host another-host.invalid\n").unwrap();

        let (out, _) = next_fetch(&weave, true);

        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(out.status.code(), Some(1), "{stderr}");
        assert!(
            stderr.contains("pid 1 host another-host.invalid"),
            "{stderr}"
        );
        assert!(!stderr.contains("delete"), "{stderr}");
        let printed = stderr
            .split('`')
            .find(|span| span.starts_with("rwv doctor --fix"))
            .unwrap_or_else(|| panic!("the refusal prints no doctor command:\n{stderr}"));
        assert!(claim_file(&weave).exists());

        let report = doctor(&weave, &["--fix"], true);
        let said = common::cli::describe(&report);
        assert!(said.contains("claim-holder-unreachable"), "{said}");
        assert!(
            claim_file(&weave).exists(),
            "bare --fix releases nothing: {said}"
        );

        let words: Vec<&str> = printed.split_whitespace().skip(2).collect();
        let released = doctor(&weave, &words, true);
        let said = common::cli::describe(&released);
        assert!(
            said.contains("[fixed] core: claim-holder-unreachable"),
            "{said}"
        );
        assert!(!claim_file(&weave).exists());
        let (out, _) = next_fetch(&weave, true);
        assert!(
            out.status.success(),
            "{}",
            common::pause::describe("fetch", &out)
        );
    }

    /// Where the filesystem has advisory locks the lock is the evidence: a
    /// claim naming another host is no one's, so doctor reports nothing and
    /// releases nothing, and the next fetch takes it over.
    #[test]
    fn with_file_locks_no_claim_is_ever_unreachable() {
        let weave = weave();
        std::fs::write(claim_file(&weave), "pid 1 host another-host.invalid\n").unwrap();

        let claim = claim_file(&weave);
        let report = doctor(
            &weave,
            &[
                "--fix",
                "--release-unreachable-claims",
                claim.to_str().unwrap(),
            ],
            false,
        );

        let said = common::cli::describe(&report);
        assert!(!report.status.success(), "{said}");
        assert!(!said.contains("claim-holder-unreachable"), "{said}");
        assert!(
            said.contains("names no claim file or checkout hold"),
            "{said}"
        );
        assert!(claim_file(&weave).exists(), "{said}");
        let (out, waited) = next_fetch(&weave, false);
        assert!(
            out.status.success(),
            "{}",
            common::pause::describe("fetch", &out)
        );
        assert!(!waited, "the next fetch waited on a claim no one holds");
        assert!(!claim_file(&weave).exists());
    }
}

#[test]
fn fetch_prunes_a_local_tag_the_remote_lacks_only_where_the_repo_sets_prune_tags() {
    let w = weave();
    w.git_member(&["tag", "local-only"]);

    assert!(w.rwv(&["fetch"]).status.success());
    assert!(
        w.git_member(&["tag", "--list", "local-only"])
            .contains("local-only"),
        "a fetch deletes no local tag by itself"
    );

    w.git_member(&["config", "fetch.pruneTags", "true"]);
    assert!(w.rwv(&["fetch"]).status.success());
    assert_eq!(
        w.git_member(&["tag", "--list", "local-only"]).trim(),
        "",
        "the repo's fetch.pruneTags takes effect in rwv's fetch"
    );
}
