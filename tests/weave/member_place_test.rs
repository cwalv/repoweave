//! `rwv member place`: what it refuses before it changes anything, and what it
//! carries when it succeeds.

use std::path::{Path, PathBuf};

use repoweave::diagnosis::State;
use repoweave::refusal::RefusalKind;

use crate::common;
use crate::common::cli::{self, refused};

const OLD: &str = "local/acme/old";
const NEW: &str = "local/acme/new";

pub(super) fn origin(tmp: &Path, name: &str) -> String {
    let origin = common::under(tmp, &format!("origins/{name}.git"));
    std::fs::create_dir_all(origin.parent().unwrap()).unwrap();
    common::init_bare_repo_with_commit(&origin);
    common::file_url(&origin)
}

/// A weave whose project `demo` holds the member `OLD`, a clone of a remote whose url places it at `NEW`, locked.
fn weave(tmp: &Path) -> (PathBuf, String) {
    let ws = tmp.join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    common::rwv()
        .args(["init", "demo", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();
    let url = origin(tmp, "acme/new");
    common::git_in(&ws, &["clone", "--quiet", &url, OLD]);
    common::rwv()
        .args(["member", "add", "--adopt", OLD])
        .current_dir(&ws)
        .assert()
        .success();
    common::rwv()
        .arg("lock")
        .current_dir(&ws)
        .assert()
        .success();
    (ws, url)
}

fn place(ws: &Path, from: &str) -> std::process::Output {
    common::rwv()
        .args(["member", "place", from])
        .current_dir(ws)
        .output()
        .unwrap()
}

fn manifest(ws: &Path) -> String {
    std::fs::read_to_string(ws.join("projects/demo/rwv.toml")).unwrap()
}

/// A refused move leaves the entry, the clone and the lock as they were: a
/// verb that moved the clone before judging the rest strands the member.
fn assert_untouched(ws: &Path, manifest_before: &str) {
    assert_eq!(manifest(ws), manifest_before);
    assert!(common::under(ws, OLD).join(".git").exists());
}

/// A role and the pin are carried to the new key, and the move is one commit
/// of the project repo holding the entry and the pin together. A move that
/// rebuilt the entry from the url would reset the role.
#[test]
fn the_move_carries_the_role_and_commits_entry_and_pin_together() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    common::rwv()
        .args(["member", "set-role", OLD, "dependency"])
        .current_dir(&ws)
        .assert()
        .success();
    let project = ws.join("projects/demo");
    let before = common::git_in(&project, &["rev-list", "--count", "HEAD"]);

    let out = place(&ws, OLD);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let text = manifest(&ws);
    assert!(text.contains(NEW) && !text.contains(OLD), "{text}");
    let held: toml::Value = text.parse().unwrap();
    assert_eq!(
        held["repositories"][NEW]["role"].as_str(),
        Some("dependency")
    );
    let after = common::git_in(&project, &["rev-list", "--count", "HEAD"]);
    assert_eq!(
        after.trim().parse::<u32>().unwrap(),
        before.trim().parse::<u32>().unwrap() + 1
    );
    let committed = common::git_in(&project, &["show", "HEAD:rwv.lock"]);
    assert!(
        committed.contains(NEW) && !committed.contains(OLD),
        "{committed}"
    );
    assert_eq!(
        common::git_in(&project, &["status", "--porcelain"]).trim(),
        ""
    );
}

/// A key of the member's entry this release does not know, which
/// `ignore-if-unknown` lists, moves with the entry, and its entry stays listed.
fn the_move_carries_a_key_listed_as(entry: &str, moved_entry: &str) {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    let project = ws.join("projects/demo");
    let text = manifest(&ws);
    let role = "role = \"owned\"\n";
    assert!(text.contains(role), "{text}");
    std::fs::write(
        project.join("rwv.toml"),
        format!(
            "ignore-if-unknown = [{entry:?}]\n{}",
            text.replacen(
                role,
                &format!("{role}mirror = \"https://mirror.example/new\"\n"),
                1
            )
        ),
    )
    .unwrap();
    common::git_in(&project, &["commit", "-qam", "a newer rwv's key"]);

    let out = place(&ws, OLD);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let text = manifest(&ws);
    let held: toml::Value = text.parse().unwrap();
    assert_eq!(
        held["repositories"][NEW]["mirror"].as_str(),
        Some("https://mirror.example/new"),
        "{text}"
    );
    assert!(!text.contains(OLD), "{text}");
    assert_eq!(
        held["ignore-if-unknown"].as_array().unwrap()[0].as_str(),
        Some(moved_entry),
        "{text}"
    );
    let committed = common::git_in(&project, &["show", "HEAD:rwv.toml"]);
    assert_eq!(committed.trim_end(), text.trim_end());
}

#[test]
fn the_move_carries_a_listed_key_this_release_does_not_know() {
    the_move_carries_a_key_listed_as("repositories.*.mirror", "repositories.*.mirror");
}

/// An entry naming the member by its key moves with it.
#[test]
fn the_move_renames_an_entry_naming_the_member_by_its_key() {
    the_move_carries_a_key_listed_as(
        &format!("repositories.\"{OLD}\".mirror"),
        &format!("repositories.\"{NEW}\".mirror"),
    );
}

/// An entry the manifest does not list is refused by name.
#[test]
fn a_path_the_manifest_does_not_list_is_refused() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    let before = manifest(&ws);
    refused(
        &place(&ws, "local/acme/none"),
        RefusalKind::RepoNotInManifest,
    );
    assert_untouched(&ws, &before);
}

/// A placement another entry holds is refused, so one placing never overwrites
/// a member.
#[test]
fn a_target_another_entry_holds_is_refused() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    let url = origin(tmp.path(), "elsewhere/new");
    common::git_in(&ws, &["clone", "--quiet", &url, NEW]);
    common::rwv()
        .args(["member", "add", "--adopt", NEW])
        .current_dir(&ws)
        .assert()
        .success();
    let before = manifest(&ws);
    refused(&place(&ws, OLD), RefusalKind::OccupiedPlacement);
    assert_untouched(&ws, &before);
}

/// A target holding something while the source clone is still there is
/// refused: a clone moved over another would destroy one.
#[test]
fn a_target_that_exists_beside_the_source_clone_is_refused() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    std::fs::create_dir_all(common::under(&ws, NEW)).unwrap();
    let before = manifest(&ws);
    refused(&place(&ws, OLD), RefusalKind::OccupiedPlacement);
    assert_untouched(&ws, &before);
}

/// With the source gone, a target that is a directory and not a clone is
/// refused rather than re-keyed onto.
#[test]
fn a_target_that_is_not_a_clone_is_refused() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    std::fs::remove_dir_all(common::under(&ws, OLD)).unwrap();
    std::fs::create_dir_all(common::under(&ws, NEW)).unwrap();
    let before = manifest(&ws);
    refused(&place(&ws, OLD), RefusalKind::NonCloneAtPlacement);
    assert_eq!(manifest(&ws), before);
}

/// With the source gone, a clone of another remote at the target is not the
/// member's checkout and is refused.
#[test]
fn a_clone_of_another_remote_at_the_target_is_refused() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    std::fs::remove_dir_all(common::under(&ws, OLD)).unwrap();
    let other = origin(tmp.path(), "elsewhere/new");
    common::git_in(&ws, &["clone", "--quiet", &other, NEW]);
    let before = manifest(&ws);
    refused(&place(&ws, OLD), RefusalKind::ForeignCloneAtPlacement);
    assert_eq!(manifest(&ws), before);
}

/// No clone at either path leaves nothing to move or to re-key onto.
#[test]
fn no_clone_at_either_path_is_refused() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    std::fs::remove_dir_all(common::under(&ws, OLD)).unwrap();
    let before = manifest(&ws);
    refused(&place(&ws, OLD), RefusalKind::MissingCanonicalClone);
    assert_eq!(manifest(&ws), before);
}

/// A member another project lists keeps its entry there, which would name a
/// path nothing holds.
#[test]
fn a_member_another_project_lists_is_refused() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    common::rwv()
        .args(["init", "other", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();
    common::rwv()
        .args(["member", "add", "--adopt", OLD, "--project", "other"])
        .current_dir(&ws)
        .assert()
        .success();
    let before = manifest(&ws);
    refused(&place(&ws, OLD), RefusalKind::SharedCloneReferenced);
    assert_untouched(&ws, &before);
}

/// A key that is already its url's placement changes nothing and succeeds.
#[test]
fn a_key_already_at_its_placement_is_a_no_op() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    assert!(place(&ws, OLD).status.success());
    let before = manifest(&ws);
    assert!(place(&ws, NEW).status.success());
    assert_eq!(manifest(&ws), before);
    assert!(common::under(&ws, NEW).join(".git").exists());
}

/// A url that places the member nowhere has no destination, and the verb
/// refuses rather than guess one.
#[test]
fn a_url_that_places_nowhere_is_refused() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    let manifest_path = ws.join("projects/demo/rwv.toml");
    let text = std::fs::read_to_string(&manifest_path).unwrap();
    let url = text
        .lines()
        .find_map(|l| l.strip_prefix("url = \""))
        .and_then(|l| l.strip_suffix('"'))
        .unwrap()
        .to_owned();
    std::fs::write(&manifest_path, text.replace(&url, "not a url or shorthand")).unwrap();
    let before = manifest(&ws);
    refused(&place(&ws, OLD), RefusalKind::UnresolvableRepoSource);
    assert_untouched(&ws, &before);
}

/// A weave holding `OLD`, a clone of the acme/old remote, with the entry's url set to the acme/new remote.
fn renamed_weave(tmp: &Path) -> (PathBuf, String, String) {
    let ws = tmp.join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    common::rwv()
        .args(["init", "demo", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();
    let old_url = origin(tmp, "acme/old");
    let new_url = origin(tmp, "acme/new");
    common::git_in(&ws, &["clone", "--quiet", &old_url, OLD]);
    for args in [
        vec!["member", "add", "--adopt", OLD],
        vec!["lock"],
        vec!["member", "set-url", OLD, new_url.as_str()],
    ] {
        common::rwv()
            .args(&args)
            .current_dir(&ws)
            .assert()
            .success();
    }
    (ws, old_url, new_url)
}

fn stderr(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn doctor_text(ws: &Path) -> String {
    let doctor = common::rwv()
        .arg("doctor")
        .current_dir(ws)
        .output()
        .unwrap();
    format!(
        "{}{}",
        String::from_utf8_lossy(&doctor.stdout),
        stderr(&doctor)
    )
}

/// set-url then place is a whole rename: the clone ends holding a remote at
/// the new url beside the old one, doctor finds no remote-url-mismatch, and
/// the verb says it added the remote.
#[test]
fn set_url_then_place_ends_with_a_remote_at_the_new_url() {
    let tmp = common::tempdir().unwrap();
    let (ws, old_url, new_url) = renamed_weave(tmp.path());
    let out = place(&ws, OLD);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("remote acme added"),
        "{}",
        stderr(&out)
    );

    let remotes = common::git_in(common::under(&ws, NEW), &["remote", "-v"]);
    assert!(remotes.contains(&new_url), "{remotes}");
    assert!(remotes.contains(&old_url), "{remotes}");
    let text = doctor_text(&ws);
    assert!(!text.contains("remote-url-mismatch"), "{text}");
}

/// A key already at its placement whose clone has no remote at its url
/// converges: the remote is added and said, and a second run changes nothing.
#[test]
fn a_key_at_its_placement_gains_the_url_remote_once() {
    let tmp = common::tempdir().unwrap();
    let (ws, _, new_url) = renamed_weave(tmp.path());
    assert!(place(&ws, OLD).status.success());
    let clone = common::under(&ws, NEW);
    common::git_in(&clone, &["remote", "remove", "acme"]);

    let again = place(&ws, NEW);
    assert!(again.status.success(), "{}", stderr(&again));
    assert!(
        stderr(&again).contains("remote acme added"),
        "{}",
        stderr(&again)
    );
    assert!(!stderr(&again).contains("nothing to change"));
    assert!(common::git_in(&clone, &["remote", "-v"]).contains(&new_url));

    let settled = place(&ws, NEW);
    assert!(settled.status.success(), "{}", stderr(&settled));
    assert!(stderr(&settled).contains("nothing to change"));
    assert!(!stderr(&settled).contains("added"));
}

/// A remote name another url holds refuses before the clone moves: the clone
/// stays at its old path and gains nothing. The one line it prints, run with a
/// name filled in, clears it, and the place then runs.
#[test]
fn a_taken_remote_name_refuses_before_the_clone_moves() {
    let tmp = common::tempdir().unwrap();
    let (ws, _, _) = renamed_weave(tmp.path());
    let clone = common::under(&ws, OLD);
    common::git_in(
        &clone,
        &["remote", "add", "acme", "file:///elsewhere/other.git"],
    );
    let remotes = common::git_in(&clone, &["remote", "-v"]);
    let before = manifest(&ws);

    let refusal = refused(&place(&ws, OLD), State::NameTaken);

    assert_untouched(&ws, &before);
    assert!(!common::under(&ws, NEW).exists());
    assert_eq!(common::git_in(&clone, &["remote", "-v"]), remotes);

    let printed: Vec<&str> = refusal
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("git "))
        .collect();
    assert_eq!(printed.len(), 1, "{refusal}");
    let line = printed[0].replace("<r>", "renamed");
    let ran = crate::common::cleared_env::command("sh")
        .args(["-c", &line])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{line}: {}", stderr(&ran));

    let again = place(&ws, OLD);
    assert!(again.status.success(), "{}", stderr(&again));
    assert!(common::under(&ws, NEW).join(".git").exists());
}

const PROJECT: &str = "projects/demo";

/// Each file below `dir` but what is in a `.git`, with its text.
pub(super) fn files_below(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let at = entry.unwrap().path();
            match at.is_dir() {
                _ if at.ends_with(".git") => {}
                true => folders.push(at),
                false => {
                    let text = std::fs::read_to_string(&at).unwrap();
                    files.push((at.strip_prefix(dir).unwrap().to_path_buf(), text));
                }
            }
        }
    }
    files.sort();
    files
}

pub(super) fn write(at: PathBuf, text: &str) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, text).unwrap();
}

pub(super) fn commits_file(clone: &Path, text: &str) {
    write(clone.join("both.txt"), text);
    common::git_in(clone, &["add", "both.txt"]);
    common::git_in(clone, &["commit", "-qm", text]);
}

/// Every object of the store of `repo`, as text.
pub(super) fn objects_of(repo: &Path) -> String {
    let all = ["cat-file", "--batch-all-objects", "--batch"];
    let out = common::git().args(all).current_dir(repo).output().unwrap();
    assert!(out.status.success());
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// What somebody has in the clone goes along as it stands, whatever git makes of
/// it, and no file that git ignores is kept anywhere by rwv.
#[test]
fn whatever_somebody_has_in_the_clone_goes_along_as_it_stands() {
    const IGNORED: &str = "made-up-text-of-an-ignored-file";
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    let clone = common::under(&ws, OLD);
    commits_file(&clone, "one");
    common::git_in(&clone, &["branch", "side"]);
    commits_file(&clone, "two");
    write(clone.join("both.txt"), "stashed");
    common::git_in(&clone, &["stash", "-q"]);
    common::git_in(&clone, &["checkout", "-q", "side"]);
    commits_file(&clone, "three");
    let rebase = common::git()
        .args(["rebase", "-q", "main"])
        .current_dir(&clone)
        .output()
        .unwrap();
    assert!(!rebase.status.success(), "the rebase stops");
    write(clone.join("both.txt"), "resolved by half");
    write(clone.join("new/untracked.txt"), "untracked");
    write(clone.join(".git/info/exclude"), "*.secret\n");
    write(clone.join("deep/a.secret"), IGNORED);
    let state = |clone: &Path| {
        let asked = [
            &["status", "--short", "--branch", "--ignored"][..],
            &["stash", "list", "-p"],
            &["rev-parse", "REBASE_HEAD", "main", "side"],
        ];
        asked.map(|args| common::git_in(clone, args))
    };
    let (had, stood) = (files_below(&clone), state(&clone));

    cli::succeed(&["member", "place", OLD], &ws);

    let moved = common::under(&ws, NEW);
    assert!(!clone.exists());
    assert_eq!(files_below(&moved), had);
    assert_eq!(state(&moved), stood);
    for repo in [moved.clone(), ws.join(PROJECT)] {
        assert!(!objects_of(&repo).contains(IGNORED), "{}", repo.display());
    }
    let open = std::fs::read_dir(ws.join(".rwv-entries"));
    for entry in open.into_iter().flatten() {
        let text = std::fs::read(entry.unwrap().path()).unwrap_or_default();
        assert!(!String::from_utf8_lossy(&text).contains(IGNORED));
    }
    common::git_in(&moved, &["rebase", "--abort"]);
    assert_eq!(
        common::git_in(&moved, &["branch", "--show-current"]),
        "side"
    );
}

/// A worktree of the clone works on after the move, with the edit that was in it,
/// wherever it stands.
#[test]
fn a_worktree_of_the_clone_inside_it_or_beside_it_works_after_the_move() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    let clone = common::under(&ws, OLD);
    let beside = tmp.path().join("beside");
    let inside = ".claude/worktrees/one";
    for (branch, at) in [("one", clone.join(inside)), ("two", beside.clone())] {
        let at = at.to_str().unwrap();
        common::git_in(&clone, &["worktree", "add", "-q", "-b", branch, at]);
        write(Path::new(at).join("edit.txt"), branch);
        common::git_in(at, &["add", "edit.txt"]);
        write(Path::new(at).join("edit.txt"), "edited since");
    }

    cli::succeed(&["member", "place", OLD], &ws);

    let moved = common::under(&ws, NEW);
    for (branch, at) in [("one", moved.join(inside)), ("two", beside)] {
        assert_eq!(common::git_in(&at, &["branch", "--show-current"]), branch);
        assert_eq!(common::git_in(&at, &["status", "--short"]), "AM edit.txt");
        common::git_in(&at, &["commit", "-qam", branch]);
        let tip = common::git_in(&at, &["rev-parse", "HEAD"]);
        assert_eq!(common::git_in(&moved, &["rev-parse", branch]), tip);
    }
    let pruned = common::git_in(&moved, &["worktree", "prune", "--dry-run", "-v"]);
    assert_eq!(pruned, "");
}

/// A worktree whose folder is away, on a disk that is not mounted, say, is named:
/// nobody could tell it where its clone went.
#[test]
fn a_worktree_whose_folder_is_away_is_named_with_status_3() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    let clone = common::under(&ws, OLD);
    let away = tmp.path().join("away");
    let at = away.to_str().unwrap();
    common::git_in(&clone, &["worktree", "add", "-q", "-b", "one", at]);
    std::fs::rename(&away, tmp.path().join("unplugged")).unwrap();

    let out = place(&ws, OLD);

    assert_eq!(out.status.code(), Some(3), "{}", cli::describe(&out));
    let said = stderr(&out);
    assert!(
        said.contains("away: left as it stands: its folder isn't there"),
        "{said}"
    );
    assert!(common::under(&ws, NEW).join(".git").exists());
    assert!(manifest(&ws).contains(NEW));
}

/// What git couldn't be told of a move keeps the clone where it is, and the
/// refusal leads on.
#[test]
fn a_clone_that_no_move_leaves_whole_is_refused_by_name() {
    let lends = |tmp: &Path, clone: &Path| {
        let lender = tmp.join("ws/local/acme/lender");
        common::git_in(
            tmp,
            &[
                "clone",
                "-q",
                clone.to_str().unwrap(),
                lender.to_str().unwrap(),
            ],
        );
        write(
            clone.join(".git/objects/info/alternates"),
            "../../../lender/.git/objects\n",
        );
        "a path written relative to it"
    };
    let has_a_submodule = |tmp: &Path, clone: &Path| {
        let sub = origin(tmp, "acme/sub");
        let at = tmp.join("beside");
        common::git_in(
            clone,
            &["worktree", "add", "-q", "-b", "one", at.to_str().unwrap()],
        );
        common::git_in(
            &at,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                &sub,
                "sub",
            ],
        );
        "has a submodule"
    };
    type Makes<'a> = &'a dyn Fn(&Path, &Path) -> &'static str;
    let all: [Makes<'_>; 2] = [&lends, &has_a_submodule];
    for makes in all {
        let tmp = common::tempdir().unwrap();
        let (ws, _) = weave(tmp.path());
        let clone = common::under(&ws, OLD);
        let because = makes(tmp.path(), &clone);
        let before = manifest(&ws);

        let said = refused(&place(&ws, OLD), RefusalKind::CloneTopology);

        assert!(said.contains(because), "{said}");
        assert!(
            said.contains(&format!("'{OLD}' can't be moved whole")),
            "{said}"
        );
        assert_untouched(&ws, &before);
        assert!(!common::under(&ws, NEW).exists());

        std::fs::rename(&clone, common::under(&ws, NEW)).unwrap();
        cli::succeed(&["member", "place", OLD], &ws);
        assert!(manifest(&ws).contains(NEW));
    }
}

#[cfg(unix)]
pub(super) fn hook(repo: &Path, name: &str, script: &str) {
    let hook = repo.join(".git/hooks").join(name);
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    common::write_executable(&hook, format!("#!/bin/sh\n{script}\n"));
}

/// The commit is refused before the clone has moved, and not after.
#[cfg(unix)]
#[test]
fn a_hook_that_refuses_the_commit_leaves_the_clone_and_the_lists_as_they_were() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    let project = ws.join(PROJECT);
    let stands = || {
        let status = common::git_in(&project, &["status", "--porcelain"]);
        (common::git_in(&project, &["rev-parse", "HEAD"]), status)
    };
    let (before, stood) = (manifest(&ws), stands());
    hook(&project, "pre-commit", "echo not here >&2\nexit 1");

    let out = place(&ws, OLD);

    assert_eq!(out.status.code(), Some(1), "{}", cli::describe(&out));
    assert!(stderr(&out).contains("not here"), "{}", stderr(&out));
    assert_untouched(&ws, &before);
    assert!(!common::under(&ws, NEW).exists());
    assert_eq!(stands(), stood);
}

/// A repository of somebody's in the clone at `clone`, with a commit and an edit, and a
/// file beside it.
#[cfg(all(unix, feature = "test-pause"))]
fn makes_a_repository_inside(clone: &Path) {
    write(clone.join("mine.txt"), "mine");
    let inner = clone.join("tools/inner");
    std::fs::create_dir_all(&inner).unwrap();
    common::git_in(&inner, &["init", "-q"]);
    commits_file(&inner, "committed inside");
    write(inner.join("both.txt"), "edited inside");
}

#[cfg(all(unix, feature = "test-pause"))]
fn has_the_repository_inside(clone: &Path) -> bool {
    let inner = clone.join("tools/inner");
    if !clone.join("mine.txt").exists() || !inner.join(".git").exists() {
        return false;
    }
    let edit = std::fs::read_to_string(inner.join("both.txt")).unwrap();
    edit == "edited inside"
        && common::git_in(&inner, &["log", "--format=%s"]) == "committed inside"
        && common::git_in(&inner, &["status", "--porcelain"]) == "M both.txt"
}

/// Where the clone with all that is in it, the entry in the file and the two committed
/// files stand, for the old path and for the new one.
#[cfg(all(unix, feature = "test-pause"))]
fn stands_at_each_path(ws: &Path) -> [[bool; 4]; 2] {
    let project = ws.join(PROJECT);
    let head = |file: &str| common::git_in(&project, &["show", &format!("HEAD:{file}")]);
    // No file stands in the moment between the old text and the new one.
    let file = std::fs::read_to_string(project.join("rwv.toml")).unwrap_or_default();
    [OLD, NEW].map(|at| {
        [
            has_the_repository_inside(&common::under(ws, at)),
            file.contains(at),
            head("rwv.toml").contains(at),
            head("rwv.lock").contains(at),
        ]
    })
}

/// Killed before each thing that it does, the next command ends it: the clone, the
/// entry and the pin are all at one path, and the same line does the rest.
#[cfg(all(unix, feature = "test-pause"))]
#[test]
fn a_place_killed_before_any_of_its_effects_is_ended_by_the_next_command() {
    const AT_ONCE: usize = 4;
    const AT_THE_OLD: [[bool; 4]; 2] = [[true; 4], [false; 4]];
    const AT_THE_NEW: [[bool; 4]; 2] = [[false; 4], [true; 4]];
    let tmp = common::tempdir().unwrap();
    let (template, _) = weave(tmp.path());
    makes_a_repository_inside(&common::under(&template, OLD));
    let args = ["member", "place", OLD, "--no-materialize"];
    let killed_before = |nth: usize| {
        let dir = tmp.path().join(nth.to_string());
        std::fs::create_dir(&dir).unwrap();
        let ws = dir.join("ws");
        let mut copy = common::cleared_env::command("cp");
        assert!(copy
            .arg("-Rp")
            .args([&template, &ws])
            .status()
            .unwrap()
            .success());
        let mut cmd = common::rwv_std();
        cmd.args(args).current_dir(&ws);
        let point = format!("effect-{nth}");
        let held = common::pause::Paused::spawn(cmd, &point, &dir.join("pause")).ok()?;
        held.kill();
        let left = stands_at_each_path(&ws);

        let said = cli::describe(&cli::succeed(&["lock"], &ws));

        let ended = stands_at_each_path(&ws);
        let is_whole = [AT_THE_OLD, AT_THE_NEW].contains(&ended);
        assert!(is_whole, "{nth}: {left:?}, then {ended:?}\n{said}");
        let again = cli::describe(&cli::run(&args, &ws));
        assert_eq!(stands_at_each_path(&ws), AT_THE_NEW, "{nth}: {again}");
        let project = ws.join(PROJECT);
        assert_eq!(common::git_in(&project, &["status", "--porcelain"]), "");
        let gone = common::under(&ws, OLD);
        assert!(!gone.exists(), "{nth}: {}", gone.display());
        Some([left, ended])
    };
    let all: Vec<[[[bool; 4]; 2]; 2]> = std::thread::scope(|scope| {
        let each = |first| {
            move || {
                (first..)
                    .step_by(AT_ONCE)
                    .map_while(killed_before)
                    .collect()
            }
        };
        let runs = (1..=AT_ONCE).map(|first| scope.spawn(each(first)));
        let runs: Vec<std::thread::ScopedJoinHandle<'_, Vec<_>>> = runs.collect();
        runs.into_iter()
            .flat_map(|run| run.join().unwrap())
            .collect()
    });
    let (left, ended): (Vec<_>, Vec<_>) =
        all.into_iter().map(|[left, ended]| (left, ended)).unzip();
    let is_between = |[old, new]: &&[[bool; 4]; 2]| new[0] && old[2] && !new[2];
    let between = left.iter().filter(is_between).count();
    assert!(
        between > 0,
        "no kill came between the move and the commit: {left:?}"
    );
    for way in [AT_THE_OLD, AT_THE_NEW] {
        assert!(ended.contains(&way), "{ended:?}");
    }
}

/// The address that the first plan gives the clone is in `rwv.toml` and in the clone's
/// own config, and nowhere else.
#[test]
fn a_user_name_and_a_password_in_the_address_are_in_no_object_that_rwv_writes() {
    const SECRETS: [&str; 2] = ["made-up-user", "made-up-password"];
    let tmp = common::tempdir().unwrap();
    let (ws, url) = weave(tmp.path());
    let project = ws.join(PROJECT);
    let secret = format!(
        "https://{}@git.example.test/acme/other.git",
        SECRETS.join(":")
    );
    let file = project.join("rwv.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace(&url, &secret)).unwrap();
    common::git_in(&project, &["commit", "-qam", "the address"]);

    let out = place(&ws, OLD);

    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(
        stderr(&out).contains("added at the url"),
        "{}",
        stderr(&out)
    );
    let moved = common::under(&ws, "git.example.test/acme/other");
    let remotes = common::git_in(&moved, &["remote", "-v"]);
    assert!(remotes.contains(&secret), "{remotes}");
    let holds_one = |text: &str| SECRETS.iter().any(|secret| text.contains(secret));
    assert!(!holds_one(&cli::describe(&out)), "{}", cli::describe(&out));
    let mut tells_of_it = 0;
    for repo in [&project, &moved] {
        let committed = common::git_in(repo, &["rev-list", "--objects", "--branches"]);
        let all = [
            "cat-file",
            "--batch-all-objects",
            "--batch-check=%(objectname)",
        ];
        for object in common::git_in(repo, &all).lines() {
            if committed.contains(object) {
                continue;
            }
            let text = common::git_in(repo, &["cat-file", "-p", object]);
            assert!(!holds_one(&text), "{object} in {}:\n{text}", repo.display());
            tells_of_it += usize::from(text.contains("git.example.test"));
        }
    }
    assert!(tells_of_it > 0);
}

/// A crate that takes another by its path beside it is patched to the other as a
/// member, though neither had its new place as the file was written.
#[test]
fn the_members_part_of_cargo_toml_is_as_the_clone_stands_in_its_new_place() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    let clone = common::under(&ws, OLD);
    let named = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n");
    let takes = "[dependencies]\nbeside = { path = \"../../beside/lib\" }\n";
    write(clone.join("Cargo.toml"), &(named("placed") + takes));
    let url = origin(tmp.path(), "beside/lib");
    cli::succeed(&["member", "add", &url, "--no-materialize"], &ws);
    write(
        common::under(&ws, "local/beside/lib").join("Cargo.toml"),
        &named("beside"),
    );
    let patches = [
        "integration",
        "set",
        "cargo-workspace",
        "patch",
        "\"committed-paths\"",
    ];
    cli::succeed(&patches, &ws);
    let args = ["member", "place", OLD, "--no-materialize"];

    cli::succeed(&args, &ws);

    let written = std::fs::read_to_string(ws.join(PROJECT).join("Cargo.toml")).unwrap();
    assert!(written.contains(NEW) && !written.contains(OLD), "{written}");
    assert!(
        written.contains("beside = { path = \"local/beside/lib\" }"),
        "{written}"
    );
    let at_root = std::fs::read_to_string(ws.join("Cargo.toml")).unwrap();
    assert_eq!(at_root, written);
}

/// The files stand and the commit is missing where a run was cut short as a tool
/// ran, or where somebody moved it all by hand: the same line commits it.
#[test]
fn what_stands_in_its_new_place_uncommitted_is_committed_by_the_same_line() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    let project = ws.join(PROJECT);
    std::fs::rename(common::under(&ws, OLD), common::under(&ws, NEW)).unwrap();
    let moved = manifest(&ws).replace(OLD, NEW);
    std::fs::write(project.join("rwv.toml"), moved).unwrap();

    cli::succeed(&["member", "place", OLD], &ws);

    for file in ["rwv.toml", "rwv.lock"] {
        let committed = common::git_in(&project, &["show", &format!("HEAD:{file}")]);
        assert!(
            committed.contains(NEW) && !committed.contains(OLD),
            "{committed}"
        );
    }
    assert_eq!(common::git_in(&project, &["status", "--porcelain"]), "");
    let subject = common::git_in(&project, &["log", "-1", "--format=%s"]);
    assert_eq!(subject, format!("member place {OLD}"));
}
