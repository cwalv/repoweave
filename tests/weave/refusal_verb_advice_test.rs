//! The advice a refusal or a verb's report prints names the rwv verb that does
//! the thing, and each printed command is run here as printed.

use std::path::Path;

use crate::common;
use common::cli::refused;
use common::{advised_command, run_advised};
use repoweave::diagnosis::State;
use repoweave::refusal::RefusalKind;

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The command printed under the choice whose phrase starts `phrase`.
fn choice_command(stderr: &str, phrase: &str) -> String {
    let mut lines = stderr
        .lines()
        .skip_while(|line| !line.trim_start().starts_with(phrase));
    lines
        .nth(1)
        .unwrap_or_else(|| panic!("no choice `{phrase}` in:\n{stderr}"))
        .trim()
        .to_owned()
}

fn init_project(parent: &Path, name: &str) -> std::path::PathBuf {
    let ws = parent.join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    common::rwv()
        .args(["init", name, "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();
    ws
}

/// A project made without a provider has no remote to publish to; the refusal
/// offered `git remote add`, a route around the verb that records the url.
/// The printed `rwv member set-url` makes the next push publish.
#[test]
fn no_push_target_on_a_project_without_a_remote_offers_member_set_url_and_it_publishes() {
    let tmp = common::tempdir().unwrap();
    let ws = init_project(tmp.path(), "demo");
    let bare = tmp.path().join("origin.git");
    common::git_in(
        tmp.path(),
        &[
            "init",
            "--bare",
            "--initial-branch=main",
            bare.to_str().unwrap(),
        ],
    );

    let out = common::rwv().arg("push").current_dir(&ws).output().unwrap();
    let stderr = refused(&out, State::PushBranchNoPushTarget);
    assert!(!stderr.contains("remote add"), "{stderr}");
    assert!(!stderr.contains("pushDefault"), "{stderr}");
    let command = choice_command(&stderr, "record the url this repo publishes to")
        .replace("<url>", &common::file_url(&bare));

    let set = run_advised(&command, &ws);
    assert!(set.status.success(), "{}", text(&set.stderr));
    let pushed = common::rwv().arg("push").current_dir(&ws).output().unwrap();
    assert!(pushed.status.success(), "{}", text(&pushed.stderr));
    assert!(!common::git_in(&bare, &["rev-parse", "refs/heads/main"]).is_empty());
}

/// `edits`/`dirty` on a `reference` member offered `git commit`, which a role
/// of no local changes cannot take; it offers setting the edits aside or
/// making the member `owned`, and each printed choice settles the refusal.
#[test]
fn dirty_edits_in_a_reference_member_offer_set_aside_or_owned_not_commit() {
    let build = || {
        let ws = common::build_workspace("alpha", &[("local/org/a", "reference")]);
        let member = ws.workspace.join("local/org/a");
        let readme = member.join("README");
        let mut perms = std::fs::metadata(&readme).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        std::fs::set_permissions(&readme, perms).unwrap();
        std::fs::write(&readme, "edited").unwrap();
        (ws, member)
    };

    let (ws, member) = build();
    let out = common::rwv()
        .arg("lock")
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    let stderr = refused(&out, State::EditsDirty);
    assert!(!stderr.contains("commit --all"), "{stderr}");
    assert!(
        stderr.contains("a `reference` member holds no local changes"),
        "{stderr}"
    );
    let owned = choice_command(&stderr, "keep your edits");
    let set = run_advised(&owned, &ws.workspace);
    assert!(set.status.success(), "{}", text(&set.stderr));
    assert_eq!(
        std::fs::read_to_string(member.join("README")).unwrap(),
        "edited"
    );

    let (ws, member) = build();
    let out = common::rwv()
        .arg("lock")
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    let stderr = refused(&out, State::EditsDirty);
    let stash = choice_command(&stderr, "set your edits aside");
    let stash = stash.replace("<checkout>", member.to_str().unwrap());
    let aside = run_advised(&stash, &ws.workspace);
    assert!(aside.status.success(), "{}", text(&aside.stderr));
    assert_eq!(
        std::fs::read_to_string(member.join("README")).unwrap(),
        "seed"
    );
    let locked = common::rwv()
        .arg("lock")
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    assert!(locked.status.success(), "{}", text(&locked.stderr));
}

/// A `reference` member whose only edit is a file the VCS does not track: the
/// printed set-aside takes that file too, and the refused verb then runs.
#[test]
fn an_untracked_file_in_a_reference_members_checkout_is_set_aside_and_the_delete_runs() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "reference")]);
    common::rwv()
        .args(["workweave", "create", "--project", "alpha", "feat"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
    let workweave = ws
        .workspace
        .parent()
        .unwrap()
        .join(".workweaves/alpha--feat");
    let member = workweave.join("local").join("org").join("a");
    std::fs::write(member.join("notes.txt"), "mine").unwrap();
    let delete = || {
        common::rwv()
            .args(["workweave", "delete", "--project", "alpha", "feat"])
            .current_dir(&ws.workspace)
            .output()
            .unwrap()
    };

    let stderr = refused(&delete(), State::EditsDirty);
    let aside = choice_command(&stderr, "set your edits aside");
    let set = run_advised(&aside, &ws.workspace);
    assert!(set.status.success(), "{}", text(&set.stderr));
    assert!(!member.join("notes.txt").exists(), "{aside}");

    let deleted = delete();
    assert!(deleted.status.success(), "{}", text(&deleted.stderr));
    assert!(!workweave.exists());
}

/// Removing a `reference` member's only store over a file the VCS does not
/// track: the printed set-aside takes the file, and the removal then names
/// what that left in the store and the line that removes it with them.
#[test]
fn an_untracked_file_in_a_reference_members_only_store_is_set_aside_and_removed_as_printed() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "reference")]);
    let member = ws.workspace.join("local").join("org").join("a");
    std::fs::write(member.join("notes.txt"), "mine").unwrap();
    let remove = |extra: &[&str]| {
        common::rwv()
            .args(["member", "remove", "local/org/a", "--delete"])
            .args(extra)
            .current_dir(&ws.workspace)
            .output()
            .unwrap()
    };

    let stderr = refused(&remove(&[]), State::EditsDirty);
    let aside = choice_command(&stderr, "set your edits aside");
    let set = run_advised(&aside, &ws.workspace);
    assert!(set.status.success(), "{}", text(&set.stderr));
    assert!(!member.join("notes.txt").exists(), "{aside}");

    let held = remove(&[]);
    assert!(!held.status.success());
    let said = text(&held.stderr);
    assert_eq!(
        RefusalKind::DroppedRepoHasUniqueCommits.token(),
        said.lines()
            .last()
            .unwrap()
            .trim_start_matches("rwv explain "),
        "{said}"
    );
    let discard = said
        .split('`')
        .find(|span| span.ends_with("--discard-unpublished"))
        .unwrap_or_else(|| panic!("no discarding removal in:\n{said}"));
    let removed = run_advised(discard, &ws.workspace);
    assert!(removed.status.success(), "{}", text(&removed.stderr));
    assert!(!member.exists());
}

/// `rwv activate <unknown>` failed with a raw "failed to read rwv.toml" and no
/// route; it refuses `project-dir-missing`, listing each existing project as
/// the command that activates it, and the printed command runs.
#[test]
fn activate_of_an_unknown_project_lists_the_existing_ones_as_commands() {
    let tmp = common::tempdir().unwrap();
    let ws = init_project(tmp.path(), "demo");

    let out = common::rwv()
        .args(["activate", "nope"])
        .current_dir(&ws)
        .output()
        .unwrap();
    let stderr = refused(&out, RefusalKind::ProjectDirMissing);
    assert!(!stderr.contains("failed to read"), "{stderr}");
    let command = advised_command(&stderr, "rwv activate");
    assert_eq!(command, "rwv activate demo");

    let activated = run_advised(&command, &ws);
    assert!(activated.status.success(), "{}", text(&activated.stderr));
}

/// `rwv member remove` left the clone and said nothing, and `doctor --all`
/// then reported `orphaned-clone`; the report says the clone stays and names
/// the command that removes it, which leaves no orphaned clone.
#[test]
fn member_remove_says_the_clone_stays_and_the_printed_delete_clears_the_orphan() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);

    let out = common::rwv()
        .args(["member", "remove", "local/org/a"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    let stderr = text(&out.stderr);
    assert!(stderr.contains("stays on disk"), "{stderr}");
    assert!(
        common::doctor_findings(&ws.workspace)
            .iter()
            .any(|f| f.contains("orphaned-clone")),
        "the clone is an orphan until it is deleted"
    );

    let command = advised_command(&stderr, "rwv member remove");
    let deleted = run_advised(&command, &ws.workspace);
    assert!(deleted.status.success(), "{}", text(&deleted.stderr));
    assert!(!ws.workspace.join("local/org/a").exists());
    assert!(
        !common::doctor_findings(&ws.workspace)
            .iter()
            .any(|f| f.contains("orphaned-clone")),
        "no orphaned clone remains"
    );
}
