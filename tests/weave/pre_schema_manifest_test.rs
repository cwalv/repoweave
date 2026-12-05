//! The member-entry keys an earlier release wrote — `version` for the declared
//! branch and `submodules` for the recursion setting — are never read at a
//! checkout's tip.
//!
//! A project naming one fails to load as `unmigrated` `member-keys`, naming
//! `rwv doctor --migrate`, which renames the keys in HEAD's file and in the
//! working file and commits only that rename. At any other commit the file is
//! read through the same rename. Each prohibition is pinned here from the side
//! that would break it: the parser, the verb, the migration and the reader of
//! another commit.

use assert_cmd::Command;
use repoweave::manifest::{Manifest, RepoPath, SubmoduleRecursion};
use repoweave::refusal::kind_of;
use std::path::{Path, PathBuf};

use crate::common;

const OLD_MANIFEST: &str = "\
# The members of this project.
[repositories.\"github/acme/server\"]
type = \"git\"
url = \"https://github.com/acme/server.git\"
version = \"main\" # tracked
role = \"owned\"
submodules = \"skip\"

[repositories.\"github/acme/lib\"]
type = \"git\"
url = \"https://github.com/acme/lib.git\"
version = \"develop\"
role = \"dependency\"
submodules = \"local\"
";

const NEW_MANIFEST: &str = "\
# The members of this project.
[repositories.\"github/acme/server\"]
type = \"git\"
url = \"https://github.com/acme/server.git\"
branch = \"main\" # tracked
role = \"owned\"
recurse-submodules = false

[repositories.\"github/acme/lib\"]
type = \"git\"
url = \"https://github.com/acme/lib.git\"
branch = \"develop\"
role = \"dependency\"
";

struct Weave {
    root: PathBuf,
    project: PathBuf,
}

fn rwv(weave: &Weave) -> Command {
    let mut cmd = common::rwv();
    cmd.current_dir(&weave.root);
    cmd
}

fn project_git(weave: &Weave, args: &[&str]) -> String {
    common::git_in(&weave.project, args)
}

fn weave_committing(parent: &Path, manifest: &str) -> Weave {
    let root = parent.join("ws");
    let project = root.join("projects/web-app");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(root.join(".rwv-active"), "web-app\n").unwrap();
    common::git_in(&project, &["init", "-b", "main"]);
    common::set_up_lock_driver(&project);
    std::fs::write(project.join("rwv.toml"), manifest).unwrap();
    std::fs::write(project.join("notes.txt"), "kept\n").unwrap();
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["commit", "-m", "initial"]);
    common::record_trunk(&project);
    Weave { root, project }
}

fn assert_routes_to(stderr: &str, token: &str) {
    let routed: Vec<&str> = stderr
        .lines()
        .filter_map(|l| l.strip_prefix("rwv explain "))
        .collect();
    assert_eq!(routed, vec![token], "stderr was:\n{stderr}");
}

fn commits(weave: &Weave) -> usize {
    project_git(weave, &["rev-list", "--count", "HEAD"])
        .parse()
        .unwrap()
}

#[test]
fn the_old_member_keys_are_refused_at_the_checked_out_tip_and_never_read() {
    for old in [
        "[repositories.\"github/acme/server\"]\ntype = \"git\"\nurl = \"https://github.com/acme/server.git\"\nversion = \"main\"\nrole = \"owned\"\n",
        "[repositories.\"github/acme/server\"]\ntype = \"git\"\nurl = \"https://github.com/acme/server.git\"\nbranch = \"main\"\nrole = \"owned\"\nsubmodules = \"skip\"\n",
    ] {
        let err = Manifest::from_toml_str(old).expect_err("an earlier release's key is not read");
        assert_eq!(
            kind_of(&err),
            Some(repoweave::refusal::RefusalKind::Unmigrated),
            "the refusal is the registry's: {err:#}"
        );
        assert!(
            format!("{err:#}").contains("rwv doctor --migrate"),
            "the refusal names its migration: {err:#}"
        );
    }
    Manifest::from_toml_str(NEW_MANIFEST).expect("control: the current spelling loads");

    let tmp = common::tempdir().unwrap();
    let weave = weave_committing(tmp.path(), OLD_MANIFEST);
    let assert = rwv(&weave).arg("lock").assert().failure();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).into_owned();
    assert!(
        stderr.contains("unmigrated member-keys") && stderr.contains("rwv doctor --migrate"),
        "a verb reading the file at the tip refuses with the registry's line: {stderr}"
    );
    assert!(
        stderr
            .lines()
            .map(|line| line.trim_start().trim_start_matches("Error: "))
            .any(|line| line.starts_with("rwv lock: ") && line.contains("unmigrated member-keys")),
        "the refusal is headed by the verb that met it: {stderr}"
    );
    assert_routes_to(&stderr, "unmigrated");
}

#[test]
fn doctor_reports_the_old_keys_as_unmigrated_and_other_breakage_as_unparseable() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_committing(tmp.path(), OLD_MANIFEST);
    let assert = rwv(&weave).args(["doctor", "--json"]).assert().failure();
    let report: serde_json::Value =
        serde_json::from_slice(&assert.get_output().stdout).expect("doctor --json prints JSON");
    let violations = report["violations"].as_array().unwrap();
    let finding = violations
        .iter()
        .find(|v| v["kind"] == "unmigrated")
        .unwrap_or_else(|| panic!("no unmigrated finding in {report}"));
    assert_eq!(finding["sub_kind"], "member-keys");
    assert!(
        finding["place"]
            .as_str()
            .unwrap()
            .ends_with("projects/web-app/rwv.toml"),
        "{finding}"
    );
    assert!(
        violations
            .iter()
            .all(|v| v["kind"] != "unparseable-project"),
        "the old keys are not also an unparseable project: {report}"
    );

    let malformed = weave_committing(
        common::tempdir().unwrap().keep().as_path(),
        "[repositories.\"github/acme/server\"\ntype = \"git\"\n",
    );
    let assert = rwv(&malformed)
        .args(["doctor", "--json"])
        .assert()
        .failure();
    let report: serde_json::Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    let finding = report["violations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["kind"] == "unparseable-project")
        .unwrap_or_else(|| panic!("no unparseable-project finding in {report}"));
    assert_eq!(
        finding["sub_kind"], "malformed",
        "a file that is broken for any other reason stays the operator's to edit"
    );
}

#[test]
fn doctor_migrate_commits_only_the_rewrite_and_leaves_the_other_edits_in_place() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_committing(tmp.path(), OLD_MANIFEST);
    let before = commits(&weave);

    let hand_edited = OLD_MANIFEST.replace("# The members", "# Hand-edited. The members");
    std::fs::write(weave.project.join("rwv.toml"), &hand_edited).unwrap();
    std::fs::write(weave.project.join("notes.txt"), "kept, and edited\n").unwrap();

    rwv(&weave)
        .args(["doctor", "--migrate"])
        .assert()
        .stdout(predicates::str::contains("[migrated] member-keys"));

    assert_eq!(
        commits(&weave),
        before + 1,
        "the repair is one commit: {}",
        project_git(&weave, &["log", "--oneline"])
    );
    assert_eq!(
        project_git(&weave, &["show", "--name-only", "--format=", "HEAD"]),
        "rwv.toml",
        "the commit touches the manifest and nothing else"
    );
    assert_eq!(
        project_git(&weave, &["show", "HEAD:rwv.toml"]),
        NEW_MANIFEST.trim_end(),
        "HEAD's file is HEAD's old file with only the keys renamed, comments kept and the \
         hand edit left out"
    );
    assert_eq!(
        std::fs::read_to_string(weave.project.join("rwv.toml")).unwrap(),
        NEW_MANIFEST.replace("# The members", "# Hand-edited. The members"),
        "the working file is renamed in place with the hand edit still in it"
    );
    assert_eq!(
        std::fs::read_to_string(weave.project.join("notes.txt")).unwrap(),
        "kept, and edited\n"
    );
    assert_eq!(
        project_git(&weave, &["diff", "--name-only"]),
        "notes.txt\nrwv.toml",
        "both uncommitted edits are still uncommitted"
    );
    assert_eq!(
        project_git(&weave, &["diff", "--cached", "--name-only"]),
        "",
        "and nothing is left staged"
    );
    Manifest::from_path(&weave.project.join("rwv.toml")).expect("the repaired file loads");
}

#[test]
fn doctor_migrate_commits_only_the_manifest_while_another_file_is_staged() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_committing(tmp.path(), OLD_MANIFEST);
    let before = commits(&weave);
    std::fs::write(weave.project.join("notes.txt"), "staged\n").unwrap();
    project_git(&weave, &["add", "notes.txt"]);

    rwv(&weave)
        .args(["doctor", "--migrate"])
        .assert()
        .stdout(predicates::str::contains("[migrated] member-keys"));

    assert_eq!(commits(&weave), before + 1, "the repair is one commit");
    assert_eq!(
        project_git(&weave, &["show", "--name-only", "--format=", "HEAD"]),
        "rwv.toml",
        "the commit takes the manifest and not the staged file"
    );
    assert_eq!(
        project_git(&weave, &["show", "HEAD:notes.txt"]),
        "kept",
        "the staged file's committed version is the one before"
    );
    assert_eq!(
        project_git(&weave, &["diff", "--cached", "--name-only"]),
        "notes.txt",
        "the staged file is still staged"
    );
    assert_eq!(
        project_git(&weave, &["show", ":notes.txt"]),
        "staged",
        "with the version staged before the repair"
    );
    assert_eq!(
        std::fs::read_to_string(weave.project.join("notes.txt")).unwrap(),
        "staged\n"
    );
}

#[test]
fn a_default_recursion_is_not_written_out() {
    let manifest = Manifest::from_toml_str(NEW_MANIFEST).unwrap();
    let lib = manifest
        .iter_entries()
        .find(|(path, _)| path.as_str() == "github/acme/lib")
        .unwrap()
        .1;
    assert_eq!(lib.recurse_submodules, SubmoduleRecursion::Recurse);
    let server = manifest
        .iter_entries()
        .find(|(path, _)| path.as_str() == "github/acme/server")
        .unwrap()
        .1;
    assert_eq!(server.recurse_submodules, SubmoduleRecursion::Skip);

    let (written, _) = Manifest::edit_text("[repositories]\n", |m| *m = manifest.clone()).unwrap();
    assert_eq!(
        written.matches("recurse-submodules").count(),
        1,
        "only the member that opted out carries the key:\n{written}"
    );
    assert!(written.contains("recurse-submodules = false"), "{written}");

    let spelled_default = NEW_MANIFEST.replace(
        "role = \"dependency\"\n",
        "role = \"dependency\"\nrecurse-submodules = true\n",
    );
    let server = RepoPath::new("github/acme/server").unwrap();
    let (recursing, _) = Manifest::edit_text(&spelled_default, |m| {
        let mut entry = m.get_entry(&server).unwrap().clone();
        entry.recurse_submodules = SubmoduleRecursion::Recurse;
        m.insert_repo(server.clone(), entry);
    })
    .unwrap();
    assert_eq!(
        recursing,
        spelled_default.replace("recurse-submodules = false\n", ""),
        "a member set back to the default loses the key; one spelled out by hand keeps it"
    );

    let renamed = repoweave::migrate::historical(OLD_MANIFEST);
    assert_eq!(
        renamed.matches("recurse-submodules").count(),
        1,
        "`submodules = \"local\"` is what an absent key means, so the rename drops it:\n{renamed}"
    );
}

#[test]
fn a_pre_schema_file_at_another_commit_is_read_through_the_migration() {
    let declared =
        Manifest::reads_at_commit(OLD_MANIFEST).expect("an old file is read, not refused");
    assert_eq!(declared.len(), 2, "every member of it is read");
    let server = declared
        .iter_entries()
        .find(|(path, _)| path.as_str() == "github/acme/server")
        .unwrap()
        .1;
    assert_eq!(server.recurse_submodules, SubmoduleRecursion::Skip);
    assert!(
        Manifest::reads_at_commit("[repositories.\"github/acme/server\"\ntype = \"git\"\n")
            .is_none(),
        "a file broken for any other reason is still refused"
    );
    assert_eq!(
        Manifest::reads_at_commit(NEW_MANIFEST).unwrap().len(),
        2,
        "control: the current spelling is read in full"
    );
    assert!(
        Manifest::reads_at_commit(&format!("{OLD_MANIFEST}\n[lock]\nforgo-tag-names = true\n"))
            .is_none(),
        "a table below the floor is refused, not read as declaring nothing"
    );
}

const SERVER_PATH: &str = "github/chatly/server";
const SERVER_URL: &str = "https://github.com/chatly/server.git";

struct Workspace {
    root: PathBuf,
    project: PathBuf,
    server: PathBuf,
}

fn commit_all(repo: &Path, file: &str, content: &str, message: &str) -> String {
    std::fs::write(repo.join(file), content).unwrap();
    common::git_in(repo, &["add", file]);
    common::git_in(repo, &["commit", "-m", message]);
    common::git_in(repo, &["rev-parse", "HEAD"])
}

fn primary_and_workweave(parent: &Path) -> (Workspace, Workspace, String) {
    let root = parent.join("primary");
    let server = root.join(SERVER_PATH);
    std::fs::create_dir_all(&server).unwrap();
    common::git_in(&server, &["init", "-b", "main"]);
    let pinned = commit_all(&server, "README.md", "init\n", "initial");

    let project = root.join("projects/web-app");
    std::fs::create_dir_all(&project).unwrap();
    common::git_in(&project, &["init", "-b", "main"]);
    common::set_up_lock_driver(&project);
    std::fs::write(
        project.join("rwv.toml"),
        format!(
            "[repositories.\"{SERVER_PATH}\"]\ntype = \"git\"\nurl = \"{SERVER_URL}\"\n\
             version = \"main\"\nrole = \"owned\"\n"
        ),
    )
    .unwrap();
    common::fixture_lock(&project, &[(SERVER_PATH, SERVER_URL, &pinned)]);
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["commit", "-m", "lock: initial"]);
    common::record_trunk(&project);
    std::fs::write(root.join(".rwv-active"), "web-app\n").unwrap();

    let ww_root = parent.join("ww");
    let ww_server = ww_root.join(SERVER_PATH);
    let ww_project = ww_root.join("projects/web-app");
    std::fs::create_dir_all(ww_server.parent().unwrap()).unwrap();
    std::fs::create_dir_all(ww_project.parent().unwrap()).unwrap();
    common::git_in(
        &server,
        &[
            "worktree",
            "add",
            &ww_server.to_string_lossy(),
            "-b",
            "ww/project",
        ],
    );
    common::git_in(
        &project,
        &[
            "worktree",
            "add",
            &ww_project.to_string_lossy(),
            "-b",
            "ww/project",
        ],
    );
    common::record_feature(&project, "ww/project", "main");
    std::fs::write(ww_root.join(".rwv-active"), "web-app\n").unwrap();

    (
        Workspace {
            root,
            project,
            server,
        },
        Workspace {
            root: ww_root,
            project: ww_project,
            server: ww_server,
        },
        pinned,
    )
}

#[test]
fn a_landing_into_a_target_whose_tip_names_the_old_keys_reads_it_through_the_migration() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, _pinned) = primary_and_workweave(tmp.path());

    let mut migrate = common::rwv();
    migrate.current_dir(&ww.root).args(["doctor", "--migrate"]);
    migrate
        .assert()
        .stdout(predicates::str::contains("[migrated] member-keys"));
    assert!(
        Manifest::from_path(&ww.project.join("rwv.toml")).is_ok(),
        "the workweave was migrated"
    );
    assert!(
        Manifest::from_path(&primary.project.join("rwv.toml")).is_ok(),
        "so was the target: --migrate is weave-wide"
    );
}

#[test]
fn the_rewrite_keeps_every_spelling_a_hand_authored_entry_can_take() {
    let inline = "[repositories]\n\"github/acme/server\" = { type = \"git\", url = \"https://github.com/acme/server.git\", version = \"main\", role = \"owned\", submodules = \"skip\" }\n";
    let renamed = repoweave::migrate::historical(inline).into_owned();
    assert_eq!(
        renamed,
        "[repositories]\n\"github/acme/server\" = { type = \"git\", url = \"https://github.com/acme/server.git\", branch = \"main\", role = \"owned\", recurse-submodules = false }\n"
    );
    Manifest::from_toml_str(&renamed).expect("the rewrite of an inline entry loads");

    let dotted = "[repositories]\n\"github/acme/server\".type = \"git\"\n\"github/acme/server\".url = \"https://github.com/acme/server.git\"\n\"github/acme/server\".role = \"owned\"\n# the tracked branch\n\"github/acme/server\".version = \"main\"\n";
    let renamed = repoweave::migrate::historical(dotted).into_owned();
    assert_eq!(
        renamed,
        dotted.replace(".version = ", ".branch = "),
        "the key is renamed where it stands and nothing around it moves"
    );
    Manifest::from_toml_str(&renamed).expect("the rewrite of a dotted-key entry loads");

    assert_eq!(
        repoweave::migrate::historical(NEW_MANIFEST),
        NEW_MANIFEST,
        "a file that names none is left alone"
    );
}

#[test]
fn the_rewrite_declines_what_it_would_have_to_guess() {
    let both = "[repositories.\"github/acme/server\"]\ntype = \"git\"\nurl = \"https://github.com/acme/server.git\"\nversion = \"main\"\nbranch = \"dev\"\nrole = \"owned\"\n";
    let odd = "[repositories.\"github/acme/server\"]\ntype = \"git\"\nurl = \"https://github.com/acme/server.git\"\nbranch = \"main\"\nrole = \"owned\"\nsubmodules = \"sometimes\"\n";
    for (text, said) in [
        (both, "names both `version` and its replacement"),
        (odd, "neither \"local\" nor \"skip\""),
    ] {
        assert_eq!(
            repoweave::migrate::historical(text),
            text,
            "a read through the migration guesses nothing either"
        );
        let tmp = common::tempdir().unwrap();
        let weave = weave_committing(tmp.path(), text);
        let before = commits(&weave);
        let out = rwv(&weave).args(["doctor", "--migrate"]).output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !out.status.success()
                && stdout.contains("[withheld] member-keys")
                && stdout.contains(said),
            "{}",
            common::cli::describe(&out)
        );
        assert_eq!(commits(&weave), before);
        assert_eq!(
            std::fs::read_to_string(weave.project.join("rwv.toml")).unwrap(),
            text,
            "the file is left as it was"
        );
    }
}

/// A `[lock]` table is state older than any arm migrates: it refuses as
/// `unmigrated` `below-floor`, naming the release that migrates it, and
/// `rwv doctor --fix` and `rwv doctor --migrate` leave the file alone.
#[test]
fn a_retired_lock_table_is_refused_below_the_floor_and_left_alone() {
    let tmp = common::tempdir().unwrap();
    let with_lock = format!("{NEW_MANIFEST}\n[lock]\nforgo-tag-names = true\n");
    let weave = weave_committing(tmp.path(), &with_lock);
    let before = commits(&weave);

    let out = rwv(&weave).args(["lock"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("unmigrated below-floor") && stderr.contains("rwv 0.27.2"),
        "{stderr}"
    );

    for args in [["doctor", "--fix"], ["doctor", "--migrate"]] {
        let out = rwv(&weave).args(args).output().unwrap();
        assert!(!out.status.success(), "{}", common::cli::describe(&out));
    }
    assert_eq!(commits(&weave), before);
    assert_eq!(
        project_git(&weave, &["show", "HEAD:rwv.toml"]),
        with_lock.trim_end()
    );
}

/// Keys `rwv.toml` does not take refuse every verb, naming `rwv doctor --fix
/// --drop-unknown-keys` and, for a key nearest one a verb writes, that verb filled with the value
/// written under it. The repair keeps the checkout as a restore point, removes the
/// keys and commits only that, and the named verbs then write what was meant.
#[test]
fn unknown_keys_are_removed_by_the_repair_and_the_named_setters_write_what_was_meant() {
    let tmp = common::tempdir().unwrap();
    let typos = NEW_MANIFEST
        .replace(
            "branch = \"develop\"\n",
            "branch = \"develop\"\nbranh = \"dev\"\n",
        )
        .replace(
            "recurse-submodules = false\n",
            "recurse-submodules = false\nhistroy = \"merge\"\n",
        );
    let weave = weave_committing(tmp.path(), &typos);
    let before = commits(&weave);

    let out = rwv(&weave).args(["lock"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("unparseable-project unknown key"),
        "{stderr}"
    );
    for line in [
        "rwv doctor --fix --drop-unknown-keys",
        "rwv member set-branch github/acme/lib dev",
        "rwv branch set-history merge --repo github/acme/server",
    ] {
        assert!(stderr.contains(line), "missing `{line}`:\n{stderr}");
    }

    let fixed = rwv(&weave)
        .args(["doctor", "--fix", "--drop-unknown-keys"])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&fixed.stdout);
    assert!(said.contains("rwv.toml does not take"), "{said}");
    assert!(
        said.contains("rwv member set-branch github/acme/lib dev"),
        "{said}"
    );
    assert_eq!(commits(&weave), before + 1);
    assert_eq!(
        project_git(&weave, &["show", "HEAD:rwv.toml"]),
        NEW_MANIFEST.trim_end(),
        "the commit removes the keys and changes nothing else"
    );
    Manifest::from_path(&weave.project.join("rwv.toml")).expect("the repaired file loads");

    rwv(&weave)
        .args([
            "branch",
            "set-history",
            "merge",
            "--repo",
            "github/acme/server",
        ])
        .assert()
        .success();
    let written = Manifest::from_path(&weave.project.join("rwv.toml")).unwrap();
    assert_eq!(
        written
            .get_entry(&repoweave::manifest::RepoPath::new("github/acme/server").unwrap())
            .and_then(|entry| entry.history),
        Some(repoweave::manifest::History::Merge),
        "the named setter writes what the misspelled key meant"
    );
}

/// A value of a known key that this rwv has no spelling for is a new meaning
/// of that key, which an older rwv refuses rather than ignores, saying a newer
/// rwv may have written it and the remedy is to upgrade. One row per
/// value-bearing family of `rwv.toml`.
#[test]
fn a_value_this_rwv_does_not_know_is_refused_as_a_newer_rwvs_in_every_family() {
    let rows: [(&str, String); 6] = [
        (
            "role",
            NEW_MANIFEST.replace("role = \"owned\"", "role = \"shared\""),
        ),
        (
            "type",
            NEW_MANIFEST.replace("type = \"git\"", "type = \"fossil\""),
        ),
        (
            "member history",
            NEW_MANIFEST.replace("role = \"owned\"", "role = \"owned\"\nhistory = \"squash\""),
        ),
        (
            "top-level history",
            format!("history = \"squash\"\n{NEW_MANIFEST}"),
        ),
        (
            "cargo patch",
            format!("{NEW_MANIFEST}\n[integrations.cargo-workspace]\npatch = \"someday\"\n"),
        ),
        (
            "cargo patch surface",
            format!(
                "{NEW_MANIFEST}\n[integrations.cargo-workspace]\npatch-surface = \"somewhere\"\n"
            ),
        ),
    ];
    for (family, manifest) in rows {
        let tmp = common::tempdir().unwrap();
        let weave = weave_committing(tmp.path(), &manifest);
        let out = rwv(&weave)
            .args(if family.contains("cargo") {
                ["doctor", "--all"]
            } else {
                ["lock", "--dirty"]
            })
            .output()
            .unwrap();
        let stderr = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(
            stderr.contains(
                "holds a value this rwv does not know: a typo, or written by a newer rwv than \
                 this one"
            ) && stderr.contains("upgrade"),
            "{family}: {stderr}"
        );
    }
}

/// A key the working file gained and HEAD's file lacks is kept in a restore point
/// of the checkout before the repair removes it.
#[test]
fn an_uncommitted_unknown_key_is_kept_in_a_backup_before_it_is_removed() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_committing(tmp.path(), NEW_MANIFEST);
    std::fs::write(
        weave.project.join("rwv.toml"),
        NEW_MANIFEST.replace(
            "branch = \"develop\"\n",
            "branch = \"develop\"\nbranh = \"dev\"\n",
        ),
    )
    .unwrap();

    let fixed = rwv(&weave)
        .args(["doctor", "--fix", "--drop-unknown-keys"])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&fixed.stdout);
    assert!(said.contains("kept as restore point"), "{said}");
    assert_eq!(
        std::fs::read_to_string(weave.project.join("rwv.toml")).unwrap(),
        NEW_MANIFEST
    );
}

/// A checkout an earlier release left, with old member keys and the lock
/// merge driver that release set up, is migrated by one `rwv doctor
/// --migrate`: the repairs that read the project see both migrated.
#[test]
fn one_doctor_migrate_migrates_the_keys_and_the_lock_merge_driver_together() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_committing(tmp.path(), OLD_MANIFEST);
    std::fs::write(
        weave.project.join(".gitattributes"),
        "rwv.lock merge=rwv-ours\n",
    )
    .unwrap();
    project_git(&weave, &["add", ".gitattributes"]);
    project_git(&weave, &["commit", "-m", "the earlier release's driver"]);
    project_git(&weave, &["config", "--unset", "merge.rwv-lock.driver"]);
    project_git(&weave, &["config", "merge.rwv-ours.driver", "true"]);

    let out = rwv(&weave).args(["doctor", "--migrate"]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success()
            && stdout.contains("[migrated] member-keys")
            && stdout.contains("[migrated] lock-driver"),
        "{}",
        common::cli::describe(&out)
    );
    let again = rwv(&weave).args(["doctor", "--migrate"]).output().unwrap();
    assert!(
        again.status.success() && !String::from_utf8_lossy(&again.stdout).contains("[migrated]"),
        "{}",
        common::cli::describe(&again)
    );
}

/// A manifest holding a retired `[workweave]` setting and a key it does not
/// take loads after `rwv doctor --migrate` and one `rwv doctor --fix
/// --drop-unknown-keys`: each is its own commit.
#[test]
fn a_migration_and_a_removal_of_an_unknown_key_each_make_one_commit() {
    let tmp = common::tempdir().unwrap();
    let both = format!(
        "{}\n[workweave]\ndiscard-unrecognized = true\n",
        NEW_MANIFEST.replace(
            "branch = \"develop\"\n",
            "branch = \"develop\"\nbranh = \"dev\"\n"
        )
    );
    let weave = weave_committing(tmp.path(), &both);
    let before = commits(&weave);

    let migrated = rwv(&weave).args(["doctor", "--migrate"]).output().unwrap();
    let said = String::from_utf8_lossy(&migrated.stdout);
    assert!(said.contains("[migrated] discard-unrecognized"), "{said}");
    let fixed = rwv(&weave)
        .args(["doctor", "--fix", "--drop-unknown-keys"])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&fixed.stdout);
    assert!(said.contains("rwv.toml does not take"), "{said}");
    assert!(
        said.contains("rwv member set-branch github/acme/lib dev"),
        "{said}"
    );
    assert_eq!(commits(&weave), before + 2);
    assert_eq!(
        project_git(&weave, &["show", "HEAD:rwv.toml"]),
        format!("{}\n\n[workweave]", NEW_MANIFEST.trim_end()),
        "the setting is gone and the table that held it stays"
    );
    Manifest::from_path(&weave.project.join("rwv.toml")).expect("both converge");
}

/// Plain `rwv doctor --fix` never removes a key `rwv.toml` does not take: it
/// may be one a newer rwv wrote. The file, the commits and the report stand as
/// they were, and the report names the flag that removes it.
#[test]
fn plain_doctor_fix_leaves_an_unknown_key_where_it_stands() {
    let tmp = common::tempdir().unwrap();
    let typos = NEW_MANIFEST.replace(
        "branch = \"develop\"\n",
        "branch = \"develop\"\nbranh = \"dev\"\n",
    );
    let weave = weave_committing(tmp.path(), &typos);
    let before = commits(&weave);
    let text_before = std::fs::read_to_string(weave.project.join("rwv.toml")).unwrap();

    let fixed = rwv(&weave).args(["doctor", "--fix"]).output().unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&fixed.stdout),
        String::from_utf8_lossy(&fixed.stderr)
    );
    assert!(!fixed.status.success(), "{said}");
    assert!(!said.contains("[fixed]"), "{said}");
    assert!(said.contains("branh"), "{said}");
    assert!(said.contains("--drop-unknown-keys"), "{said}");
    assert_eq!(commits(&weave), before);
    assert_eq!(
        std::fs::read_to_string(weave.project.join("rwv.toml")).unwrap(),
        text_before
    );
    assert_eq!(
        project_git(&weave, &["show", "HEAD:rwv.toml"]),
        typos.trim_end()
    );
}

/// Plain `--fix` migrates nothing: a manifest with the old keys stays as it is
/// and the report names `rwv doctor --migrate`.
#[test]
fn plain_doctor_fix_leaves_the_old_keys_and_names_the_migration() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_committing(tmp.path(), OLD_MANIFEST);
    let before = commits(&weave);

    let out = rwv(&weave).args(["doctor", "--fix"]).output().unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.status.success(), "{said}");
    assert!(!said.contains("[fixed]"), "{said}");
    assert!(
        said.contains("unmigrated member-keys") && said.contains("rwv doctor --migrate"),
        "{said}"
    );
    assert_eq!(commits(&weave), before);
    assert_eq!(
        std::fs::read_to_string(weave.project.join("rwv.toml")).unwrap(),
        OLD_MANIFEST
    );
}

/// The migration makes a state a landing reads migrated everywhere at once:
/// run once from the workweave, the target's tip reads whole and the landing
/// lands.
#[test]
fn a_landing_lands_after_one_migration_from_the_workweave() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, _pinned) = primary_and_workweave(tmp.path());
    common::cli::run(&["doctor", "--migrate"], &ww.root);
    let advanced = commit_all(&ww.server, "change.txt", "workweave change\n", "ww: change");
    common::fixture_lock(&ww.project, &[(SERVER_PATH, SERVER_URL, &advanced)]);
    common::git_in(&ww.project, &["add", "rwv.lock"]);
    common::git_in(&ww.project, &["commit", "-m", "lock: ww change"]);

    common::cli::succeed(&["land", "--history", "linear"], &ww.root);
    assert_eq!(
        common::git_in(&primary.server, &["rev-parse", "main"]),
        advanced,
        "the landing moved the target's member to the workweave's commit"
    );
}

fn hook_reading_the_working_tree(weave: &Weave, file: &str, refuse: bool) -> PathBuf {
    let hooks = weave.root.parent().unwrap().join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let seen = weave.root.parent().unwrap().join(format!("seen-{file}"));
    let verdict = if refuse { "exit 1" } else { "exit 0" };
    common::write_executable(
        &hooks.join("commit-msg"),
        format!(
            "#!/bin/sh\nunset GIT_INDEX_FILE\ncat '{file}' > '{}'\n{verdict}\n",
            seen.display()
        ),
    );
    common::git_in(
        &weave.project,
        &["config", "core.hooksPath", &hooks.to_string_lossy()],
    );
    seen
}

#[test]
fn a_commit_hook_reading_the_working_tree_sees_the_migrated_manifest() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_committing(tmp.path(), OLD_MANIFEST);
    let seen = hook_reading_the_working_tree(&weave, "rwv.toml", false);

    rwv(&weave)
        .args(["doctor", "--migrate"])
        .assert()
        .stdout(predicates::str::contains("committing only that"));

    assert_eq!(
        std::fs::read_to_string(seen).unwrap(),
        NEW_MANIFEST,
        "the working file already holds the migration when the hook runs"
    );
    assert!(project_git(&weave, &["log", "--format=%s", "-1"]).contains("migrate"));
}

#[test]
fn a_refused_migration_commit_leaves_the_index_and_the_working_file_as_found() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_committing(tmp.path(), OLD_MANIFEST);
    let hand_edited = OLD_MANIFEST.replace("# The members", "# Hand-edited. The members");
    std::fs::write(weave.project.join("rwv.toml"), &hand_edited).unwrap();
    let before = commits(&weave);
    hook_reading_the_working_tree(&weave, "rwv.toml", true);

    rwv(&weave).args(["doctor", "--migrate"]).assert().failure();

    assert_eq!(commits(&weave), before);
    assert_eq!(
        project_git(&weave, &["status", "--porcelain", "--", "rwv.toml"]),
        "M rwv.toml",
        "modified in the working tree only, nothing staged"
    );
    assert_eq!(
        std::fs::read_to_string(weave.project.join("rwv.toml")).unwrap(),
        hand_edited
    );
}

#[test]
fn a_commit_hook_sees_the_migrated_attribute_file_and_a_refusal_restores_it() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_committing(tmp.path(), NEW_MANIFEST);
    let legacy = "rwv.lock merge=rwv-ours\n";
    std::fs::write(weave.project.join(".gitattributes"), legacy).unwrap();
    project_git(&weave, &["add", ".gitattributes"]);
    project_git(&weave, &["commit", "-m", "the earlier release's driver"]);
    project_git(&weave, &["config", "--unset", "merge.rwv-lock.driver"]);
    let before = commits(&weave);

    hook_reading_the_working_tree(&weave, ".gitattributes", true);
    rwv(&weave).args(["doctor", "--migrate"]).assert().failure();
    assert_eq!(commits(&weave), before);
    assert_eq!(
        project_git(&weave, &["status", "--porcelain", "--", ".gitattributes"]),
        ""
    );
    assert_eq!(
        std::fs::read_to_string(weave.project.join(".gitattributes")).unwrap(),
        legacy
    );
    let seen = weave.root.parent().unwrap().join("seen-.gitattributes");
    assert_ne!(
        std::fs::read_to_string(&seen).unwrap(),
        legacy,
        "the hook saw the migrated attribute file"
    );
}

#[test]
fn a_refused_migration_commit_keeps_the_version_the_operator_had_staged() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_committing(tmp.path(), OLD_MANIFEST);
    let staged = OLD_MANIFEST.replace("# The members", "# Staged. The members");
    std::fs::write(weave.project.join("rwv.toml"), &staged).unwrap();
    project_git(&weave, &["add", "rwv.toml"]);
    let working = OLD_MANIFEST.replace("# The members", "# Working. The members");
    std::fs::write(weave.project.join("rwv.toml"), &working).unwrap();
    hook_reading_the_working_tree(&weave, "rwv.toml", true);

    rwv(&weave).args(["doctor", "--migrate"]).assert().failure();

    assert_eq!(
        project_git(&weave, &["show", ":rwv.toml"]),
        staged.trim_end()
    );
    assert_eq!(
        std::fs::read_to_string(weave.project.join("rwv.toml")).unwrap(),
        working
    );
}
