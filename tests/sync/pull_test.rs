//! `rwv pull`: fetch, fast-forward the project branch only, then update.

use serde_json::Value;
use std::path::PathBuf;

use crate::common;

pub(super) const MEMBER: &str = "github/example/server";
pub(super) const PROJECT: &str = "web-app";

pub(super) struct Weave {
    _root: tempfile::TempDir,
    pub(super) parent: PathBuf,
    pub(super) primary: PathBuf,
    member_origin: PathBuf,
    forge: PathBuf,
    project_origin: PathBuf,
    project_forge: PathBuf,
}

impl Weave {
    fn member(&self) -> PathBuf {
        self.primary.join(MEMBER)
    }

    fn project(&self) -> PathBuf {
        self.primary.join("projects").join(PROJECT)
    }

    fn member_url(&self) -> String {
        common::file_url(&self.member_origin)
    }

    pub(super) fn git_member(&self, args: &[&str]) -> String {
        common::git_in(self.member(), args)
    }

    pub(super) fn git_project(&self, args: &[&str]) -> String {
        common::git_in(self.project(), args)
    }

    /// A colleague adds a commit on the member origin's `main`.
    fn forge_member_commit(&self, file: &str) -> String {
        common::git_in(&self.forge, &["pull", "--quiet", "origin", "main"]);
        std::fs::write(self.forge.join(file), file).unwrap();
        common::git_in(&self.forge, &["add", file]);
        common::git_in(&self.forge, &["commit", "-m", file]);
        common::git_in(&self.forge, &["push", "origin", "main"]);
        common::git_in(&self.forge, &["rev-parse", "HEAD"])
    }

    /// A colleague commits to the project origin's `main`: `rwv.toml`
    /// rewritten by `manifest` when given, `rwv.lock` pinning the member at
    /// `pin` when given.
    pub(super) fn forge_project_commit(
        &self,
        manifest: Option<String>,
        pin: Option<&str>,
    ) -> String {
        let forge = &self.project_forge;
        common::git_in(forge, &["pull", "--quiet", "origin", "main"]);
        if let Some(manifest) = manifest {
            std::fs::write(forge.join("rwv.toml"), manifest).unwrap();
        }
        if let Some(pin) = pin {
            common::fixture_lock(forge, &[(MEMBER, &self.member_url(), pin)]);
        }
        let notes = std::fs::read_to_string(forge.join("notes.txt")).unwrap_or_default();
        std::fs::write(forge.join("notes.txt"), format!("{notes}colleague\n")).unwrap();
        common::git_in(forge, &["add", "-A"]);
        common::git_in(forge, &["commit", "-m", "colleague"]);
        common::git_in(forge, &["push", "origin", "main"]);
        common::git_in(forge, &["rev-parse", "HEAD"])
    }

    fn manifest_with_role(&self, role: &str) -> String {
        format!(
            "[repositories]\n[repositories.\"{MEMBER}\"]\ntype = \"git\"\nurl = \"{}\"\n\
             branch = \"main\"\nrole = \"{role}\"\n",
            self.member_url()
        )
    }

    pub(super) fn rwv(&self, args: &[&str]) -> std::process::Output {
        common::rwv()
            .args(args)
            .current_dir(&self.primary)
            .output()
            .expect("rwv runs")
    }
}

pub(super) fn weave() -> Weave {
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
    common::set_up_lock_driver(&project);
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["commit", "-m", "manifest and lock"]);
    common::git_in(&project, &["push", "origin", "main"]);
    common::record_trunk(&project);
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
    let project_forge = parent.join("project-forge");
    common::git_in(
        &parent,
        &[
            "clone",
            &project_origin.to_string_lossy(),
            &project_forge.to_string_lossy(),
        ],
    );
    common::git_in(&project_forge, &["config", "user.email", "t@t.com"]);

    Weave {
        _root: root,
        parent,
        primary,
        member_origin,
        forge,
        project_origin,
        project_forge,
    }
}

fn stdout(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub(super) fn stderr(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn pull_fast_forwards_the_project_branch_then_aligns_the_members_to_its_lock() {
    let weave = weave();
    let old_member = weave.git_member(&["rev-parse", "HEAD"]);
    let new_member = weave.forge_member_commit("member-work.txt");
    let new_project = weave.forge_project_commit(None, Some(&new_member));

    let out = weave.rwv(&["pull"]);

    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(weave.git_project(&["rev-parse", "HEAD"]), new_project);
    assert_eq!(
        weave.git_member(&["rev-parse", "HEAD"]),
        new_member,
        "the member follows the lock the pulled branch holds (was {old_member})"
    );
    assert!(
        stdout(&out).contains(&format!("projects/{PROJECT}: took 'main'")),
        "{}",
        stdout(&out)
    );
}

#[test]
fn pull_takes_in_a_branch_of_the_same_repo_the_project_branch_records_as_its_upstream() {
    let weave = weave();
    let new_project = weave.forge_project_commit(None, None);
    weave.git_project(&["fetch", "--quiet", "origin"]);
    weave.git_project(&["branch", "incoming", "origin/main"]);
    weave.git_project(&["config", "branch.main.remote", "."]);
    weave.git_project(&["config", "branch.main.merge", "refs/heads/incoming"]);

    let out = weave.rwv(&["pull"]);

    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(weave.git_project(&["rev-parse", "HEAD"]), new_project);
    assert!(
        stdout(&out).contains(&format!("projects/{PROJECT}: took 'main'")),
        "{}",
        stdout(&out)
    );
}

#[test]
fn pull_takes_in_a_generated_file_the_upstream_commits_byte_for_byte_over_the_untracked_one() {
    let weave = weave();
    let upstream = upstream_commits_the_generated_file(&weave);

    let out = weave.rwv(&["pull"]);

    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(weave.git_project(&["rev-parse", "HEAD"]), upstream);
    assert_eq!(weave.git_project(&["status", "--porcelain"]), "");
}

/// A colleague commits, upstream, the generated file this weave holds
/// untracked, with the same bytes; returns the upstream tip.
fn upstream_commits_the_generated_file(weave: &Weave) -> String {
    assert!(weave.rwv(&["doctor", "--fix"]).status.success());
    let name = format!("{PROJECT}.code-workspace");
    let generated = std::fs::read(weave.project().join(&name)).expect("generated");
    let forge = &weave.project_forge;
    common::git_in(forge, &["pull", "--quiet", "origin", "main"]);
    std::fs::write(forge.join(&name), &generated).unwrap();
    common::git_in(forge, &["add", &name]);
    common::git_in(forge, &["commit", "-m", "commit the generated file"]);
    common::git_in(forge, &["push", "origin", "main"]);
    common::git_in(forge, &["rev-parse", "HEAD"])
}

#[test]
fn a_pull_killed_after_it_took_a_generated_file_out_of_its_way_is_named_by_doctor_and_run_again_to_the_upstream(
) {
    let weave = weave();
    let upstream = upstream_commits_the_generated_file(&weave);
    let generated = weave.project().join(format!("{PROJECT}.code-workspace"));
    let mut command = common::rwv_std();
    command.args(["pull"]).current_dir(&weave.primary);
    let held = common::pause::Paused::spawn(command, "advance-marked", &weave.parent.join("pause"))
        .unwrap_or_else(|e| panic!("{e}"));
    held.kill();
    assert!(
        !generated.exists(),
        "fixture check: the kill came after the removal"
    );

    let doctor = weave.rwv(&["doctor"]);
    assert!(
        stdout(&doctor).contains("managed-file-missing")
            && stdout(&doctor).contains("doctor --fix"),
        "{}",
        stdout(&doctor)
    );
    let out = weave.rwv(&["pull"]);

    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(weave.git_project(&["rev-parse", "HEAD"]), upstream);
    assert!(generated.exists());
    assert_eq!(weave.git_project(&["status", "--porcelain"]), "");
}

#[test]
fn pull_json_reports_the_fetch_the_project_branch_and_the_update() {
    let weave = weave();
    let new_member = weave.forge_member_commit("member-work.txt");
    let new_project = weave.forge_project_commit(None, Some(&new_member));

    let out = weave.rwv(&["pull", "--json"]);

    assert!(out.status.success(), "{}", stderr(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["project"]["result"], "advanced");
    assert_eq!(doc["project"]["to"], new_project.as_str());
    assert!(doc["fetched"].as_array().unwrap().len() == 2);
    assert!(doc["outcomes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|o| o["path"] == MEMBER && o["status"] == "ok"));
}

#[test]
fn pull_reports_a_member_the_pulled_lock_moved_backward_as_re_pinned() {
    let weave = weave();
    let old_member = weave.git_member(&["rev-parse", "HEAD"]);
    let new_member = weave.forge_member_commit("member-work.txt");
    weave.git_member(&["pull", "--quiet", "origin", "main"]);
    weave.git_project(&["config", "user.email", "t@t.com"]);
    common::fixture_lock(
        &weave.project(),
        &[(MEMBER, &weave.member_url(), &new_member)],
    );
    weave.git_project(&["commit", "-qam", "lock: member work"]);
    weave.git_project(&["push", "origin", "main"]);
    weave.forge_project_commit(None, Some(&old_member));

    let out = weave.rwv(&["pull"]);

    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains(&format!(
            "re-pinned {MEMBER}: {} -> {}",
            &new_member[..12],
            &old_member[..12]
        )),
        "{text}"
    );
}

#[test]
fn pull_reports_each_member_entry_the_pulled_manifest_changed() {
    let weave = weave();
    weave.forge_project_commit(Some(weave.manifest_with_role("dependency")), None);

    let out = weave.rwv(&["pull"]);

    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains(&format!(
            "member-changed {MEMBER}: role: owned -> dependency"
        )),
        "{}",
        stdout(&out)
    );
}

#[test]
fn pull_reset_to_upstream_takes_no_repo_and_a_member_is_reset_by_update_remote() {
    let weave = weave();
    let before = weave.git_project(&["rev-parse", "HEAD"]);

    let out = weave.rwv(&[
        "pull",
        "--reset-to-upstream",
        &format!("projects/{PROJECT}"),
    ]);

    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("unexpected argument"),
        "{}",
        stderr(&out)
    );
    assert_eq!(weave.git_project(&["rev-parse", "HEAD"]), before);
}

#[test]
fn pull_refuses_a_diverged_project_branch_and_moves_nothing() {
    let weave = weave();
    std::fs::write(weave.project().join("local.txt"), "mine\n").unwrap();
    weave.git_project(&["add", "local.txt"]);
    weave.git_project(&["commit", "-m", "mine"]);
    let mine = weave.git_project(&["rev-parse", "HEAD"]);
    let new_member = weave.forge_member_commit("member-work.txt");
    weave.forge_project_commit(None, Some(&new_member));
    let member_before = weave.git_member(&["rev-parse", "HEAD"]);

    let out = weave.rwv(&["pull"]);

    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(
        err.contains(&format!(
            "projects/{PROJECT}: push-branch diverged (1 ahead, 1 behind)"
        )),
        "{err}"
    );
    assert!(err.contains("rwv pull --merge-upstream"), "{err}");
    assert!(err.contains("rwv pull --reset-to-upstream\n"), "{err}");
    assert!(err.contains("rwv explain push-branch"), "{err}");
    assert_eq!(weave.git_project(&["rev-parse", "HEAD"]), mine);
    assert_eq!(
        weave.git_member(&["rev-parse", "HEAD"]),
        member_before,
        "the update step does not run behind a refused take-in"
    );
}

#[test]
fn pull_refuses_while_the_project_repo_has_uncommitted_changes_the_branch_would_cross() {
    let weave = weave();
    let before = weave.git_project(&["rev-parse", "HEAD"]);
    weave.forge_project_commit(Some(weave.manifest_with_role("dependency")), None);
    let mut manifest = std::fs::read_to_string(weave.project().join("rwv.toml")).unwrap();
    manifest.push_str("# local note\n");
    std::fs::write(weave.project().join("rwv.toml"), manifest).unwrap();

    let out = weave.rwv(&["pull"]);

    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains(&format!(
            "projects/{PROJECT}: edits rwv.toml or rwv.lock uncommitted"
        )),
        "{}",
        stderr(&out)
    );
    assert_eq!(weave.git_project(&["rev-parse", "HEAD"]), before);
}

#[test]
fn pull_with_nothing_to_take_in_still_updates_the_members() {
    let weave = weave();
    std::fs::write(weave.project().join("local.txt"), "mine\n").unwrap();
    weave.git_project(&["add", "local.txt"]);
    weave.git_project(&["commit", "-m", "mine"]);
    let tip = weave.git_project(&["rev-parse", "HEAD"]);
    weave.git_member(&["switch", "--detach", "HEAD"]);

    let out = weave.rwv(&["pull"]);

    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("is ahead of its upstream, so nothing to take in"),
        "{}",
        stdout(&out)
    );
    assert_eq!(weave.git_project(&["rev-parse", "HEAD"]), tip);
    assert!(stdout(&out).contains("rwv update:"), "{}", stdout(&out));
}

#[test]
fn pull_stops_before_taking_anything_in_when_a_fetch_could_not_complete() {
    let weave = weave();
    let before = weave.git_project(&["rev-parse", "HEAD"]);
    weave.forge_project_commit(None, None);
    common::take_offline(weave.member());

    let out = weave.rwv(&["pull"]);

    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("nothing was taken in"),
        "{}",
        stderr(&out)
    );
    assert_eq!(weave.git_project(&["rev-parse", "HEAD"]), before);
    let _ = &weave.project_origin;
}

/// The upstream commit's `rwv.toml` is judged before the project branch moves:
/// one that does not parse refuses the take-in, as sync refuses the same
/// commit, and nothing moves.
fn pull_refuses_an_upstream_whose_manifest_does_not_parse(manifest: &str, args: &[&str]) {
    let weave = weave();
    if args.contains(&"--reset-to-upstream") || args.contains(&"--merge-upstream") {
        std::fs::write(weave.project().join("local.txt"), "mine\n").unwrap();
        weave.git_project(&["add", "local.txt"]);
        weave.git_project(&["commit", "-m", "mine"]);
    }
    let before = weave.git_project(&["rev-parse", "HEAD"]);
    weave.forge_project_commit(Some(manifest.to_owned()), None);

    let out = weave.rwv(args);

    common::cli::refused(&out, repoweave::diagnosis::State::UnparseableProjectAt);
    assert!(
        stderr(&out).contains("a commit on origin/main that makes its rwv.toml parse fixes it"),
        "{}",
        stderr(&out)
    );
    assert_eq!(weave.git_project(&["rev-parse", "HEAD"]), before);
    assert!(weave.rwv(&["status"]).status.success());
}

#[test]
fn pull_refuses_an_emptied_upstream_manifest_before_it_moves() {
    pull_refuses_an_upstream_whose_manifest_does_not_parse("", &["pull"]);
}

#[test]
fn pull_refuses_an_upstream_manifest_cut_mid_line_before_it_moves() {
    pull_refuses_an_upstream_whose_manifest_does_not_parse(
        "[repositories]\n[repositories.\"github/example/server\"]\ntype = \"gi",
        &["pull"],
    );
}

#[test]
fn pull_reset_to_upstream_refuses_an_emptied_upstream_manifest_before_it_moves() {
    pull_refuses_an_upstream_whose_manifest_does_not_parse("", &["pull", "--reset-to-upstream"]);
}

#[test]
fn pull_merge_upstream_refuses_an_emptied_upstream_manifest_before_it_moves() {
    pull_refuses_an_upstream_whose_manifest_does_not_parse("", &["pull", "--merge-upstream"]);
}

#[test]
fn a_pull_that_merges_a_drop_says_which_clone_it_left_and_what_is_in_it() {
    let weave = weave();
    weave.git_project(&["config", "user.email", "t@t.com"]);
    weave.git_project(&["config", "user.name", "T"]);
    weave.git_project(&["commit", "--allow-empty", "-m", "local work"]);
    weave.forge_project_commit(Some("[repositories]\n".to_owned()), None);
    std::fs::write(weave.member().join("scratch.txt"), "untracked\n").unwrap();

    let out = weave.rwv(&["pull", "--merge-upstream"]);

    let text = format!("{}{}", stdout(&out), stderr(&out));
    let clone = weave.member().to_str().unwrap().replace('\\', "/");
    assert!(
        text.contains(&format!(
            "{MEMBER}: its clone is left at {clone}\n    what keeps it, as last fetched: 1 untracked file (scratch.txt)\n"
        )),
        "{text}"
    );
    assert!(weave.member().join("scratch.txt").is_file());
}

#[test]
fn a_pull_that_cannot_file_a_starting_state_does_not_start() {
    let weave = weave();
    std::fs::write(weave.project().join("local.txt"), "mine\n").unwrap();
    weave.git_project(&["add", "local.txt"]);
    weave.git_project(&["commit", "-m", "mine"]);
    let mine = weave.git_project(&["rev-parse", "HEAD"]);
    let new_member = weave.forge_member_commit("member-work.txt");
    weave.forge_project_commit(None, Some(&new_member));
    let member_before = weave.git_member(&["rev-parse", "HEAD"]);
    weave.git_project(&["update-ref", "refs/rwv/pre-op", "HEAD"]);

    let out = weave.rwv(&["pull", "--merge-upstream"]);

    let err = common::cli::refused(&out, repoweave::refusal::RefusalKind::StartingStateUnfiled);
    assert!(err.contains("so the operation did not start"), "{err}");
    assert_eq!(weave.git_project(&["rev-parse", "HEAD"]), mine);
    assert_eq!(weave.git_member(&["rev-parse", "HEAD"]), member_before);
    for repo in [weave.project(), weave.member()] {
        assert_eq!(
            common::git_in(&repo, &["for-each-ref", "refs/rwv/pre-op/"]),
            "",
            "{}",
            repo.display()
        );
    }
    assert!(!weave.primary.join(".rwv-op").exists());
    assert!(!weave.primary.join(common::OP_LEASE).exists());

    weave.git_project(&["update-ref", "-d", "refs/rwv/pre-op"]);
    let again = weave.rwv(&["pull", "--merge-upstream"]);
    assert!(again.status.success(), "{}", stderr(&again));
    assert!(weave.project().join("notes.txt").exists());
}

/// An upstream lock the merge cannot read, a newer rwv's or a truncated one,
/// is refused before the project branch moves: a merge writes a lock built
/// from the pins it read, and reading none from it would drop the pins and
/// every field it did not know.
#[test]
fn pull_merge_upstream_refuses_an_upstream_lock_it_cannot_read_before_it_moves() {
    for truncated in [false, true] {
        let weave = weave();
        std::fs::write(weave.project().join("local.txt"), "mine\n").unwrap();
        weave.git_project(&["add", "local.txt"]);
        weave.git_project(&["commit", "-m", "mine"]);
        let new_member = weave.forge_member_commit("member-work.txt");
        weave.forge_project_commit(None, Some(&new_member));
        let forge = &weave.project_forge;
        let text = std::fs::read_to_string(forge.join("rwv.lock")).unwrap();
        let damaged = if truncated {
            text[..text.len() / 2].to_owned()
        } else {
            let mut lock: Value = serde_json::from_str(&text).unwrap();
            for entry in lock["repositories"].as_object_mut().unwrap().values_mut() {
                entry["shallow"] = Value::Bool(true);
            }
            serde_json::to_string_pretty(&lock).unwrap()
        };
        // raw lock bytes: a lock this rwv's builder cannot write is the subject.
        std::fs::write(forge.join("rwv.lock"), damaged).unwrap();
        common::git_in(forge, &["commit", "-qam", "unreadable lock"]);
        common::git_in(forge, &["push", "origin", "main"]);
        let before = (
            weave.git_project(&["rev-parse", "HEAD"]),
            weave.git_member(&["rev-parse", "HEAD"]),
        );

        let out = weave.rwv(&["pull", "--merge-upstream"]);

        let said = common::cli::describe(&out);
        assert!(!out.status.success(), "truncated={truncated}: {said}");
        let named = if truncated {
            said.contains("does not parse")
                && said.contains("no project checkout stands on that commit")
        } else {
            said.contains("written by a newer rwv than this one")
        };
        assert!(named, "truncated={truncated}: {said}");
        assert_eq!(
            (
                weave.git_project(&["rev-parse", "HEAD"]),
                weave.git_member(&["rev-parse", "HEAD"])
            ),
            before,
            "truncated={truncated}"
        );
        assert!(
            !weave.primary.join(".rwv-op").exists(),
            "truncated={truncated}"
        );
    }
}

/// The member is dropped by a pull, its upstream moves on, and a colleague
/// lists it again at that newer commit; the clone the drop left is still here.
/// Returns the weave and the commit the colleague pins.
fn weave_whose_dropped_member_is_listed_again(
    local_commit: Option<(&str, &str)>,
) -> (Weave, String) {
    let weave = weave();
    weave.git_project(&["config", "user.email", "t@t.com"]);
    weave.git_project(&["config", "user.name", "T"]);
    weave.forge_project_commit(Some("[repositories]\n".to_owned()), None);
    let dropped = weave.rwv(&["pull"]);
    assert!(dropped.status.success(), "{}", stderr(&dropped));
    assert!(weave.member().join(".git").exists());
    let newer = weave.forge_member_commit("newer.txt");
    if let Some((file, content)) = local_commit {
        std::fs::write(weave.project().join(file), content).unwrap();
        weave.git_project(&["add", file]);
        weave.git_project(&["commit", "-m", "local work"]);
    }
    weave.forge_project_commit(Some(weave.manifest_with_role("owned")), Some(&newer));
    (weave, newer)
}

fn assert_the_listed_again_member_was_fetched_and_aligned(
    weave: &Weave,
    newer: &str,
    out: &std::process::Output,
) {
    let text = format!("{}{}", stdout(out), stderr(out));
    assert!(out.status.success(), "{text}");
    assert!(!text.contains("unreachable"), "{text}");
    assert_eq!(weave.git_member(&["rev-parse", "HEAD"]), newer, "{text}");
}

#[test]
fn pull_fetches_a_member_it_lists_again_whose_clone_a_drop_left() {
    let (weave, newer) = weave_whose_dropped_member_is_listed_again(None);

    let out = weave.rwv(&["pull", "--json"]);

    assert_the_listed_again_member_was_fetched_and_aligned(&weave, &newer, &out);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let fetched: Vec<&str> = doc["fetched"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| record["path"].as_str().unwrap())
        .collect();
    assert_eq!(fetched, [format!("projects/{PROJECT}")]);
}

#[test]
fn pull_merge_upstream_fetches_a_member_it_lists_again_whose_clone_a_drop_left() {
    let (weave, newer) = weave_whose_dropped_member_is_listed_again(Some(("local.txt", "mine\n")));

    let out = weave.rwv(&["pull", "--merge-upstream"]);

    assert_the_listed_again_member_was_fetched_and_aligned(&weave, &newer, &out);
}

#[test]
fn pull_reset_to_upstream_fetches_a_member_it_lists_again_whose_clone_a_drop_left() {
    let (weave, newer) = weave_whose_dropped_member_is_listed_again(Some(("local.txt", "mine\n")));

    let out = weave.rwv(&["pull", "--reset-to-upstream"]);

    assert_the_listed_again_member_was_fetched_and_aligned(&weave, &newer, &out);
}

#[test]
fn pull_names_a_member_it_lists_again_that_it_could_not_fetch_after_the_branch_moved() {
    let (weave, _) = weave_whose_dropped_member_is_listed_again(None);
    let upstream_tip = common::git_in(&weave.project_forge, &["rev-parse", "HEAD"]);
    common::take_offline(weave.member());

    let out = weave.rwv(&["pull"]);

    let said = format!("{}{}", stdout(&out), stderr(&out));
    assert_eq!(out.status.code(), Some(3), "{said}");
    let named = format!("rwv pull: {MEMBER}: origin did not give");
    assert!(said.contains(&named), "{said}");
    assert!(said.contains("rwv fetch\n"), "{said}");
    assert_eq!(weave.git_project(&["rev-parse", "HEAD"]), upstream_tip);
}

#[test]
fn pull_continue_fetches_a_member_the_merge_it_finishes_lists_again() {
    let (weave, newer) = weave_whose_dropped_member_is_listed_again(Some(("notes.txt", "mine\n")));

    let stopped = weave.rwv(&["pull", "--merge-upstream"]);
    assert!(!stopped.status.success(), "{}", stderr(&stopped));
    std::fs::write(weave.project().join("notes.txt"), "resolved\n").unwrap();
    weave.git_project(&["add", "notes.txt"]);
    let out = weave.rwv(&["pull", "--continue"]);

    assert_the_listed_again_member_was_fetched_and_aligned(&weave, &newer, &out);
}

#[test]
fn pull_does_not_contact_a_member_it_lists_again_whose_clone_holds_the_pin() {
    let weave = weave();
    let held = weave.git_member(&["rev-parse", "HEAD"]);
    weave.forge_project_commit(Some("[repositories]\n".to_owned()), None);
    let dropped = weave.rwv(&["pull"]);
    assert!(dropped.status.success(), "{}", stderr(&dropped));
    weave.forge_project_commit(Some(weave.manifest_with_role("owned")), Some(&held));
    common::take_offline(weave.member());

    let out = weave.rwv(&["pull", "--json"]);

    assert!(out.status.success(), "{}", stderr(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["fetched"].as_array().unwrap().len(), 1);
}

#[test]
fn pull_reset_to_upstream_takes_along_an_edit_off_its_way_and_refuses_over_one_on_it() {
    let weave = weave();
    std::fs::write(weave.project_forge.join("other.txt"), "theirs\n").unwrap();
    weave.forge_project_commit(None, None);
    assert!(weave.rwv(&["pull"]).status.success());
    weave.forge_project_commit(None, None);
    std::fs::write(weave.project().join("local.txt"), "mine\n").unwrap();
    weave.git_project(&["add", "local.txt"]);
    weave.git_project(&["commit", "-qm", "mine"]);
    let stood = weave.git_project(&["rev-parse", "HEAD"]);
    std::fs::write(weave.project().join("other.txt"), "an edit\n").unwrap();
    let notes = weave.project().join("notes.txt");
    let as_committed = std::fs::read_to_string(&notes).unwrap();
    std::fs::write(&notes, "an edit\n").unwrap();

    let refused = weave.rwv(&["pull", "--reset-to-upstream"]);

    assert!(!refused.status.success(), "{}", stderr(&refused));
    assert!(
        stderr(&refused).contains("notes.txt"),
        "{}",
        stderr(&refused)
    );
    assert_eq!(weave.git_project(&["rev-parse", "HEAD"]), stood);

    std::fs::write(&notes, as_committed).unwrap();
    let out = weave.rwv(&["pull", "--reset-to-upstream"]);

    assert!(out.status.success(), "{}", stderr(&out));
    let upstream = common::git_in(&weave.project_forge, &["rev-parse", "HEAD"]);
    assert_eq!(weave.git_project(&["rev-parse", "HEAD"]), upstream);
    let other = std::fs::read_to_string(weave.project().join("other.txt")).unwrap();
    assert_eq!(other, "an edit\n");
}
