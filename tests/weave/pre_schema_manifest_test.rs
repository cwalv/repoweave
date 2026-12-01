//! The member-entry keys an earlier release wrote — `version` for the declared
//! branch and `submodules` for the recursion setting — are never read.
//!
//! At the checked-out tip a project naming one fails to load as
//! `unparseable-project`, naming `rwv doctor --fix`, which renames the keys in
//! HEAD's file and in the working file and commits only that rename. At any
//! other commit the file declares nothing. Each prohibition is pinned here
//! from the side that would break it: the parser, the verb, the repair and the
//! reader of another commit.

use assert_cmd::Command;
use repoweave::manifest::{
    rewrite_pre_schema_keys, Manifest, PreSchemaManifest, RepoPath, SubmoduleRecursion,
};
use repoweave::refusal::kind_of;
use std::path::{Path, PathBuf};

use crate::common;

use repoweave::diagnosis::State;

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
        assert!(
            err.is::<PreSchemaManifest>(),
            "the refusal is the typed pre-schema one, not a generic parse failure: {err:#}"
        );
        assert_eq!(
            kind_of(&err),
            None,
            "the refusal is a state of the table, so no token names it: {err:#}"
        );
        assert!(
            format!("{err:#}").contains("`rwv doctor --fix`"),
            "the refusal names its fix: {err:#}"
        );
    }
    Manifest::from_toml_str(NEW_MANIFEST).expect("control: the current spelling loads");

    let tmp = common::tempdir().unwrap();
    let weave = weave_committing(tmp.path(), OLD_MANIFEST);
    let assert = rwv(&weave).arg("lock").assert().failure();
    let stderr: String = String::from_utf8_lossy(&assert.get_output().stderr)
        .lines()
        .filter(|line| !line.starts_with("target:"))
        .map(|line| format!("{line}\n"))
        .collect();
    assert_eq!(
        stderr,
        "rwv lock: failed to load project 'web-app'\n\
         rwv lock: projects/web-app: unparseable-project here\n\
         \x20   github/acme/lib: `version` is now `branch`\n\
         \x20   github/acme/lib: `submodules` is now `recurse-submodules`\n\
         \x20   github/acme/server: `version` is now `branch`\n\
         \x20   github/acme/server: `submodules` is now `recurse-submodules`\n\
         choices:\n\
         \x20 rewrite the keys an earlier release wrote, committing only that\n\
         \x20   rwv doctor --fix\n\
         \n\
         rwv explain unparseable-project\n",
        "a verb reading the file at the tip refuses with the kind's envelope"
    );
    assert_routes_to(&stderr, "unparseable-project");
}

#[test]
fn the_refusal_carries_axis_state_listing_and_choices_under_json() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_committing(tmp.path(), OLD_MANIFEST);
    let assert = rwv(&weave).args(["update", "--json"]).assert().failure();
    let envelope: serde_json::Value = serde_json::from_slice(&assert.get_output().stdout)
        .expect("a verb refused before printing anything prints the refusal envelope");
    let refused = envelope["refused"].as_array().expect("refused is an array");
    assert_eq!(refused.len(), 1, "{envelope}");
    let line = &refused[0];
    assert_eq!(line["path"], "projects/web-app");
    assert_eq!(line["axis"], "unparseable-project");
    assert_eq!(line["state"], "here");
    assert_eq!(
        line["listed"],
        serde_json::json!([
            "github/acme/lib: `version` is now `branch`",
            "github/acme/lib: `submodules` is now `recurse-submodules`",
            "github/acme/server: `version` is now `branch`",
            "github/acme/server: `submodules` is now `recurse-submodules`",
        ])
    );
    assert_eq!(line["facts"], serde_json::json!([]));
    assert_eq!(
        line["choices"],
        serde_json::json!([{
            "id": null,
            "phrase": "rewrite the keys an earlier release wrote, committing only that",
            "where": null,
            "run": ["rwv doctor --fix"],
        }])
    );
}

#[test]
fn doctor_reports_the_old_keys_as_the_one_unparseable_project_it_repairs() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_committing(tmp.path(), OLD_MANIFEST);
    let assert = rwv(&weave).args(["doctor", "--json"]).assert().failure();
    let report: serde_json::Value =
        serde_json::from_slice(&assert.get_output().stdout).expect("doctor --json prints JSON");
    let finding = report["violations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["kind"] == "unparseable-project")
        .unwrap_or_else(|| panic!("no unparseable-project finding in {report}"));
    assert_eq!(finding["sub_kind"], "pre-schema");
    let message = finding["message"].as_str().unwrap();
    assert!(
        message.starts_with("failed to parse rwv.toml at ")
            && message.contains("rwv.toml names member-entry keys an earlier release wrote"),
        "the finding names the file and what is wrong with it: {message}"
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
fn doctor_fix_commits_only_the_rewrite_and_leaves_the_other_edits_in_place() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_committing(tmp.path(), OLD_MANIFEST);
    let before = commits(&weave);

    let hand_edited = OLD_MANIFEST.replace("# The members", "# Hand-edited. The members");
    std::fs::write(weave.project.join("rwv.toml"), &hand_edited).unwrap();
    std::fs::write(weave.project.join("notes.txt"), "kept, and edited\n").unwrap();

    rwv(&weave)
        .args(["doctor", "--fix"])
        .assert()
        .stdout(predicates::str::contains(
            "rewrote what an earlier release wrote",
        ));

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
fn doctor_fix_commits_only_the_manifest_while_another_file_is_staged() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_committing(tmp.path(), OLD_MANIFEST);
    let before = commits(&weave);
    std::fs::write(weave.project.join("notes.txt"), "staged\n").unwrap();
    project_git(&weave, &["add", "notes.txt"]);

    rwv(&weave)
        .args(["doctor", "--fix"])
        .assert()
        .stdout(predicates::str::contains(
            "rewrote what an earlier release wrote",
        ));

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

    let renamed = rewrite_pre_schema_keys(OLD_MANIFEST).unwrap().unwrap();
    assert_eq!(
        renamed.matches("recurse-submodules").count(),
        1,
        "`submodules = \"local\"` is what an absent key means, so the rename drops it:\n{renamed}"
    );
}

#[test]
fn a_pre_schema_file_at_another_commit_declares_nothing() {
    let declared = Manifest::from_other_commit(OLD_MANIFEST).expect("an old file is not refused");
    assert!(
        declared.is_empty() && declared.integrations.is_empty() && declared.workweave.is_none(),
        "no member, integration or setting of it is read"
    );
    assert!(
        Manifest::from_other_commit("[repositories.\"github/acme/server\"\ntype = \"git\"\n")
            .is_err(),
        "a file broken for any other reason is still refused"
    );
    assert_eq!(
        Manifest::from_other_commit(NEW_MANIFEST).unwrap().len(),
        2,
        "control: the current spelling is read in full"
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
fn a_landing_into_a_target_whose_tip_names_the_old_keys_refuses_naming_doctor_fix() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, _pinned) = primary_and_workweave(tmp.path());

    let mut doctor = common::rwv();
    doctor.current_dir(&ww.root).args(["doctor", "--fix"]);
    doctor.assert().stdout(predicates::str::contains(
        "rewrote what an earlier release wrote",
    ));
    assert!(
        Manifest::from_path(&ww.project.join("rwv.toml")).is_ok(),
        "the workweave was repaired"
    );
    assert!(
        Manifest::from_path(&primary.project.join("rwv.toml")).is_err(),
        "the target was not"
    );

    let advanced = commit_all(&ww.server, "change.txt", "workweave change\n", "ww: change");
    common::fixture_lock(&ww.project, &[(SERVER_PATH, SERVER_URL, &advanced)]);
    common::git_in(&ww.project, &["add", "rwv.lock"]);
    common::git_in(&ww.project, &["commit", "-m", "lock: ww change"]);

    let before = common::git_in(&primary.server, &["rev-parse", "main"]);
    let out = common::cli::run(&["land"], &ww.root);
    common::cli::refused(&out, State::UnparseableProjectAt);
    assert_eq!(
        common::git_in(&primary.server, &["rev-parse", "main"]),
        before,
        "a landing into a pre-schema tip moves nothing"
    );
    let _ = advanced;
}

#[test]
fn the_rewrite_keeps_every_spelling_a_hand_authored_entry_can_take() {
    let inline = "[repositories]\n\"github/acme/server\" = { type = \"git\", url = \"https://github.com/acme/server.git\", version = \"main\", role = \"owned\", submodules = \"skip\" }\n";
    let renamed = rewrite_pre_schema_keys(inline).unwrap().unwrap();
    assert_eq!(
        renamed,
        "[repositories]\n\"github/acme/server\" = { type = \"git\", url = \"https://github.com/acme/server.git\", branch = \"main\", role = \"owned\", recurse-submodules = false }\n"
    );
    Manifest::from_toml_str(&renamed).expect("the rewrite of an inline entry loads");

    let dotted = "[repositories]\n\"github/acme/server\".type = \"git\"\n\"github/acme/server\".url = \"https://github.com/acme/server.git\"\n\"github/acme/server\".role = \"owned\"\n# the tracked branch\n\"github/acme/server\".version = \"main\"\n";
    let renamed = rewrite_pre_schema_keys(dotted).unwrap().unwrap();
    assert_eq!(
        renamed,
        dotted.replace(".version = ", ".branch = "),
        "the key is renamed where it stands and nothing around it moves"
    );
    Manifest::from_toml_str(&renamed).expect("the rewrite of a dotted-key entry loads");

    assert_eq!(
        rewrite_pre_schema_keys(NEW_MANIFEST).unwrap(),
        None,
        "a file that names none is left alone"
    );
}

#[test]
fn the_rewrite_declines_what_it_would_have_to_guess() {
    let both = "[repositories.\"github/acme/server\"]\ntype = \"git\"\nurl = \"https://github.com/acme/server.git\"\nversion = \"main\"\nbranch = \"dev\"\nrole = \"owned\"\n";
    let err = rewrite_pre_schema_keys(both).unwrap_err().to_string();
    assert!(
        err.contains("github/acme/server") && err.contains("`version`"),
        "{err}"
    );

    let odd = "[repositories.\"github/acme/server\"]\ntype = \"git\"\nurl = \"https://github.com/acme/server.git\"\nbranch = \"main\"\nrole = \"owned\"\nsubmodules = \"sometimes\"\n";
    let err = rewrite_pre_schema_keys(odd).unwrap_err().to_string();
    assert!(err.contains("neither \"local\" nor \"skip\""), "{err}");
}

/// A checkout an earlier release left, with old member keys and the lock
/// merge driver that release set up, is migrated by one `rwv doctor --fix`:
/// the keys are rewritten before the repairs that read the project run.
#[test]
fn one_doctor_fix_migrates_the_keys_and_the_lock_merge_driver_together() {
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

    let out = rwv(&weave).args(["doctor", "--fix"]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("rewrote what an earlier release wrote")
            && stdout.contains("lock merge driver's attribute line"),
        "{}",
        common::cli::describe(&out)
    );
    let again = rwv(&weave).args(["doctor", "--fix"]).output().unwrap();
    assert!(
        !String::from_utf8_lossy(&again.stdout).contains("[fixed]"),
        "{}",
        common::cli::describe(&again)
    );
}

/// A `[lock]` table an earlier release read is refused naming `rwv doctor
/// --fix`, and that repair removes it, committing only that, so the manifest
/// loads.
#[test]
fn a_retired_lock_table_is_removed_by_the_repair_its_refusal_names() {
    let tmp = common::tempdir().unwrap();
    let with_lock = format!("{NEW_MANIFEST}\n[lock]\nforgo-tag-names = true\n");
    let weave = weave_committing(tmp.path(), &with_lock);
    let before = commits(&weave);

    let out = rwv(&weave).args(["lock"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("`rwv doctor --fix` removes it"), "{stderr}");

    rwv(&weave)
        .args(["doctor", "--fix"])
        .assert()
        .stdout(predicates::str::contains(
            "rewrote what an earlier release wrote",
        ));
    assert_eq!(commits(&weave), before + 1);
    let committed = project_git(&weave, &["show", "HEAD:rwv.toml"]);
    assert!(!committed.contains("[lock]"), "{committed}");
    Manifest::from_path(&weave.project.join("rwv.toml")).expect("the repaired file loads");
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

/// A manifest holding a retired `[lock]` table and a key it does not take
/// loads after one `rwv doctor --fix`: each repair is its own commit.
#[test]
fn one_repair_removes_a_retired_lock_table_and_an_unknown_key_together() {
    let tmp = common::tempdir().unwrap();
    let both = format!(
        "{}\n[lock]\nforgo-tag-names = true\n",
        NEW_MANIFEST.replace(
            "branch = \"develop\"\n",
            "branch = \"develop\"\nbranh = \"dev\"\n"
        )
    );
    let weave = weave_committing(tmp.path(), &both);
    let before = commits(&weave);

    let fixed = rwv(&weave)
        .args(["doctor", "--fix", "--drop-unknown-keys"])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&fixed.stdout);
    assert!(
        said.contains("rewrote what an earlier release wrote"),
        "{said}"
    );
    assert!(said.contains("rwv.toml does not take"), "{said}");
    assert!(
        said.contains("rwv member set-branch github/acme/lib dev"),
        "{said}"
    );
    assert_eq!(commits(&weave), before + 2);
    assert_eq!(
        project_git(&weave, &["show", "HEAD:rwv.toml"]),
        NEW_MANIFEST.trim_end()
    );
    Manifest::from_path(&weave.project.join("rwv.toml")).expect("one repair converges");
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

/// What an earlier release wrote is rewritten by plain `--fix`, and an unknown
/// key beside it is left.
#[test]
fn plain_doctor_fix_rewrites_the_old_keys_and_leaves_an_unknown_key() {
    let tmp = common::tempdir().unwrap();
    let both = OLD_MANIFEST.replace(
        "version = \"develop\"\n",
        "version = \"develop\"\nbranh = \"dev\"\n",
    );
    let weave = weave_committing(tmp.path(), &both);

    rwv(&weave).args(["doctor", "--fix"]).output().unwrap();
    let kept = std::fs::read_to_string(weave.project.join("rwv.toml")).unwrap();
    assert!(kept.contains("branh = \"dev\""), "{kept}");
    assert!(!kept.contains("version"), "{kept}");
}

/// The refused landing's choice run as printed: `rwv doctor --fix` where the
/// target is checked out rewrites its tip's keys and commits that, and the
/// landing then lands.
#[test]
fn the_doctor_fix_a_refused_landing_names_on_the_target_lets_it_land_again() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, _pinned) = primary_and_workweave(tmp.path());
    common::cli::run(&["doctor", "--fix"], &ww.root);
    assert!(Manifest::from_path(&ww.project.join("rwv.toml")).is_ok());
    let advanced = commit_all(&ww.server, "change.txt", "workweave change\n", "ww: change");
    common::fixture_lock(&ww.project, &[(SERVER_PATH, SERVER_URL, &advanced)]);
    common::git_in(&ww.project, &["add", "rwv.lock"]);
    common::git_in(&ww.project, &["commit", "-m", "lock: ww change"]);
    let text = common::cli::refused(
        &common::cli::run(&["land"], &ww.root),
        State::UnparseableProjectAt,
    );

    let place = format!("committing only that, in {}", primary.root.display());
    let choice = text
        .find(&place)
        .unwrap_or_else(|| panic!("the choice names where the target is checked out: {text}"));
    let printed = text[choice..]
        .lines()
        .nth(1)
        .map(str::trim)
        .unwrap_or_default();
    assert_eq!(printed, "rwv doctor --fix", "{text}");
    let args: Vec<&str> = printed["rwv ".len()..].split_whitespace().collect();
    let fixed = common::cli::run(&args, &primary.root);
    assert!(
        common::cli::describe(&fixed).contains("rewrote what an earlier release wrote"),
        "{}",
        common::cli::describe(&fixed)
    );

    assert!(
        Manifest::from_path(&primary.project.join("rwv.toml")).is_ok(),
        "the target's tip was rewritten"
    );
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
        .args(["doctor", "--fix"])
        .assert()
        .stdout(predicates::str::contains("committing only that rewrite"));

    assert_eq!(
        std::fs::read_to_string(seen).unwrap(),
        NEW_MANIFEST,
        "the working file already holds the migration when the hook runs"
    );
    assert!(project_git(&weave, &["log", "--format=%s", "-1"]).contains("rewrite"));
}

#[test]
fn a_refused_migration_commit_leaves_the_index_and_the_working_file_as_found() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_committing(tmp.path(), OLD_MANIFEST);
    let hand_edited = OLD_MANIFEST.replace("# The members", "# Hand-edited. The members");
    std::fs::write(weave.project.join("rwv.toml"), &hand_edited).unwrap();
    let before = commits(&weave);
    hook_reading_the_working_tree(&weave, "rwv.toml", true);

    rwv(&weave).args(["doctor", "--fix"]).assert().failure();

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
    rwv(&weave).args(["doctor", "--fix"]).assert().failure();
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

    rwv(&weave).args(["doctor", "--fix"]).assert().failure();

    assert_eq!(
        project_git(&weave, &["show", ":rwv.toml"]),
        staged.trim_end()
    );
    assert_eq!(
        std::fs::read_to_string(weave.project.join("rwv.toml")).unwrap(),
        working
    );
}
