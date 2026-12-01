//! `rwv integration set-enabled` and `rwv integration set`: each changes one key
//! of an `[integrations.<name>]` table, commits that change and what its
//! regeneration wrote, and nothing else the project repo holds uncommitted.
//! Enabling authors the managed files; disabling strips what the integration
//! authored, and the commit carries the strip.

use std::path::PathBuf;

use crate::common;
use common::{git_in, PushWorkspace};

const APP: &str = "github/acme/app";

fn weave() -> PushWorkspace {
    common::build_workspace("proj", &[(APP, "owned")])
}

fn project(w: &PushWorkspace) -> PathBuf {
    w.workspace.join("projects").join(&w.project_name)
}

fn run(w: &PushWorkspace, args: &[&str]) -> std::process::Output {
    common::rwv()
        .args(args)
        .current_dir(&w.workspace)
        .output()
        .expect("rwv runs")
}

fn text(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn succeeded(out: &std::process::Output) -> String {
    assert!(out.status.success(), "{}", text(out));
    text(out)
}

fn commits(w: &PushWorkspace) -> usize {
    git_in(project(w), &["rev-list", "--count", "HEAD"])
        .trim()
        .parse()
        .unwrap()
}

fn committed_manifest(w: &PushWorkspace) -> String {
    git_in(project(w), &["show", "HEAD:rwv.toml"])
}

fn status(w: &PushWorkspace) -> String {
    git_in(
        project(w),
        &["status", "--porcelain", "--untracked-files=all"],
    )
}

#[test]
fn set_enabled_authors_the_managed_files_and_commits_them_with_the_key() {
    let w = weave();
    let before = commits(&w);

    succeeded(&run(&w, &["integration", "set-enabled", "gita", "true"]));

    assert_eq!(commits(&w), before + 1);
    assert!(committed_manifest(&w).contains("[integrations.gita]\nenabled = true"));
    assert!(project(&w).join("gita/repos.csv").is_file());
    let tracked = git_in(project(&w), &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(tracked.contains("gita/groups.csv"), "{tracked}");
    assert_eq!(status(&w), "");
}

const WORKSPACE_FILE: &str = "proj.code-workspace";

fn tracked(w: &PushWorkspace) -> String {
    git_in(project(w), &["ls-tree", "-r", "--name-only", "HEAD"])
}

#[test]
fn set_enabled_false_strips_what_it_authored_and_commits_the_strip_with_the_key() {
    let w = weave();
    succeeded(&run(
        &w,
        &["integration", "set-enabled", "vscode-workspace", "true"],
    ));
    assert!(tracked(&w).contains(WORKSPACE_FILE), "{}", tracked(&w));
    let before = commits(&w);

    let said = succeeded(&run(
        &w,
        &["integration", "set-enabled", "vscode-workspace", "false"],
    ));

    assert_eq!(commits(&w), before + 1, "{said}");
    assert!(committed_manifest(&w).contains("[integrations.vscode-workspace]\nenabled = false"));
    assert!(!project(&w).join(WORKSPACE_FILE).exists(), "{said}");
    assert!(!tracked(&w).contains(WORKSPACE_FILE), "{}", tracked(&w));
    assert_eq!(status(&w), "", "{said}");
}

#[test]
fn materialize_commits_the_strip_of_an_integration_disabled_by_hand() {
    let w = weave();
    succeeded(&run(
        &w,
        &["integration", "set-enabled", "vscode-workspace", "true"],
    ));
    let manifest = project(&w).join("rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    let disabled = text.replace(
        "[integrations.vscode-workspace]\nenabled = true",
        "[integrations.vscode-workspace]\nenabled = false",
    );
    assert_ne!(text, disabled, "{text}");
    std::fs::write(&manifest, disabled).unwrap();

    let said = succeeded(&run(&w, &["materialize"]));

    assert!(said.contains("[stripped] vscode-workspace"), "{said}");
    assert!(
        !tracked(&w).contains(WORKSPACE_FILE),
        "{said}\n{}",
        tracked(&w)
    );
    assert_eq!(status(&w), "M rwv.toml", "{said}");
}

/// A strip of a file that also holds the operator's own uncommitted edit
/// removes rwv's region, keeps the edit, and leaves the file for the
/// operator's commit.
#[test]
fn materialize_leaves_the_strip_of_a_file_holding_operator_edits_uncommitted() {
    let w = weave();
    succeeded(&run(
        &w,
        &["integration", "set-enabled", "vscode-workspace", "true"],
    ));
    let file = project(&w).join(WORKSPACE_FILE);
    let mut doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    doc["settings"]["editor.tabSize"] = 7.into();
    std::fs::write(&file, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
    let manifest = project(&w).join("rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    let disabled = text.replace(
        "[integrations.vscode-workspace]\nenabled = true",
        "[integrations.vscode-workspace]\nenabled = false",
    );
    assert_ne!(text, disabled, "{text}");
    std::fs::write(&manifest, disabled).unwrap();

    let said = succeeded(&run(&w, &["materialize"]));

    let kept = std::fs::read_to_string(&file).unwrap();
    assert!(
        kept.contains("editor.tabSize") && !kept.contains("rwv.generated"),
        "{said}\n{kept}"
    );
    assert!(tracked(&w).contains(WORKSPACE_FILE), "{}", tracked(&w));
    assert!(status(&w).contains(WORKSPACE_FILE), "{}", status(&w));
}

#[test]
fn set_commits_one_key_and_leaves_another_hand_edit_uncommitted() {
    let w = weave();
    let manifest = project(&w).join("rwv.toml");
    let hand = format!(
        "{}\n# a hand edit\n",
        std::fs::read_to_string(&manifest).unwrap()
    );
    std::fs::write(&manifest, hand).unwrap();
    let before = commits(&w);

    succeeded(&run(
        &w,
        &[
            "integration",
            "set",
            "static-files",
            "files",
            r#"["turbo.json"]"#,
        ],
    ));

    assert_eq!(commits(&w), before + 1);
    let committed = committed_manifest(&w);
    assert!(
        committed.contains("files = [\"turbo.json\"]"),
        "{committed}"
    );
    assert!(!committed.contains("a hand edit"), "{committed}");
    assert!(status(&w).contains("M rwv.toml"), "{}", status(&w));
}

#[test]
fn a_name_or_key_no_integration_takes_refuses_naming_the_accepted_ones() {
    let w = weave();
    let before = commits(&w);

    let name = run(&w, &["integration", "set-enabled", "nosuch", "true"]);
    let said = common::cli::refused(
        &name,
        repoweave::refusal::RefusalKind::UnknownIntegrationSetting,
    );
    assert!(
        said.contains("`npm-workspaces`") && said.contains("`gita`"),
        "{said}"
    );

    let key = run(&w, &["integration", "set", "static-files", "nokey", "1"]);
    let said = common::cli::refused(
        &key,
        repoweave::refusal::RefusalKind::UnknownIntegrationSetting,
    );
    assert!(
        said.contains("`enabled`") && said.contains("`files`"),
        "{said}"
    );

    let value = run(
        &w,
        &[
            "integration",
            "set",
            "cargo-workspace",
            "rustc-wrapper",
            "sccache",
        ],
    );
    let said = common::cli::refused(
        &value,
        repoweave::refusal::RefusalKind::UnknownIntegrationSetting,
    );
    assert!(said.contains("quote a string"), "{said}");

    let enabled = run(&w, &["integration", "set", "gita", "enabled", "true"]);
    let said = common::cli::refused(&enabled, repoweave::refusal::RefusalKind::InapplicableFlag);
    assert!(said.contains("rwv integration set-enabled gita"), "{said}");

    assert_eq!(commits(&w), before, "nothing was committed");
    assert_eq!(status(&w), "");
}

#[test]
fn install_is_refused_on_an_integration_with_no_install_hook_and_taken_on_one_with_one() {
    let w = weave();
    let before = commits(&w);

    for hookless in ["gita", "go-work", "vscode-workspace", "static-files"] {
        let out = run(&w, &["integration", "set", hookless, "install", "false"]);
        let said = common::cli::refused(
            &out,
            repoweave::refusal::RefusalKind::UnknownIntegrationSetting,
        );
        assert!(said.contains("`install`"), "{hookless}: {said}");
    }
    assert_eq!(commits(&w), before, "nothing was committed");

    succeeded(&run(
        &w,
        &["integration", "set", "npm-workspaces", "install", "false"],
    ));
    assert!(committed_manifest(&w).contains("install = false"));
}

#[test]
fn a_manifest_holding_install_on_a_hookless_integration_is_named_by_doctor_and_fixed() {
    let w = weave();
    let manifest = project(&w).join("rwv.toml");
    let mut held = std::fs::read_to_string(&manifest).unwrap();
    held.push_str("\n[integrations.gita]\ninstall = false\n");
    std::fs::write(&manifest, held).unwrap();
    git_in(project(&w), &["commit", "-qam", "install on gita, by hand"]);

    let doctor = text(&run(&w, &["doctor"]));
    assert!(doctor.contains("install"), "{doctor}");
    assert!(doctor.contains("doctor --fix"), "{doctor}");

    succeeded(&run(&w, &["doctor", "--fix", "--drop-unknown-keys"]));
    assert!(!committed_manifest(&w).contains("install = false"));
    assert_eq!(
        git_in(project(&w), &["status", "--porcelain", "rwv.toml"]),
        ""
    );
    succeeded(&run(&w, &["status"]));
}

#[test]
fn a_value_rwv_toml_already_holds_changes_nothing() {
    let w = weave();
    succeeded(&run(&w, &["integration", "set-enabled", "gita", "true"]));
    let before = commits(&w);

    let said = succeeded(&run(&w, &["integration", "set-enabled", "gita", "true"]));

    assert!(said.contains("nothing to change"), "{said}");
    assert_eq!(commits(&w), before);
}

/// A second project in the weave changes nothing the first one tracks: its
/// `.code-workspace` holds only what its own name and settings derive.
#[test]
fn a_second_project_leaves_the_first_ones_tracked_files_and_doctor_clean() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    let rwv = |args: &[&str]| {
        let out = common::rwv().args(args).current_dir(&ws).output().unwrap();
        succeeded(&out)
    };
    rwv(&["init", "one", "--history", "linear"]);
    rwv(&["init", "two", "--history", "linear"]);
    rwv(&["activate", "one"]);

    let doctor = rwv(&["doctor"]);
    assert!(!doctor.contains("vscode-workspace"), "{doctor}");
    rwv(&["doctor", "--fix"]);
    let one = ws.join("projects").join("one");
    assert_eq!(
        git_in(&one, &["status", "--porcelain", "--untracked-files=all"]),
        ""
    );
}

/// gita's `repos.csv` names each repo by its absolute path in one weave, so it
/// is never tracked: a workweave elsewhere writes its own, with no drift and
/// nothing uncommitted, and a project that tracks one from before is
/// converged by the next materialization.
#[test]
fn gita_repos_csv_is_generated_per_weave_and_never_tracked() {
    let w = weave();
    succeeded(&run(&w, &["integration", "set-enabled", "gita", "true"]));
    assert!(!tracked(&w).contains("gita/repos.csv"), "{}", tracked(&w));
    assert_eq!(status(&w), "");

    let said = succeeded(&run(
        &w,
        &["workweave", "create", "--project", "proj", "seat"],
    ));
    assert!(!said.contains("drift"), "{said}");
    let seat = w
        .workspace
        .parent()
        .unwrap()
        .join(".workweaves")
        .join("proj--seat");
    let seat_project = seat.join("projects").join(&w.project_name);
    let csv = std::fs::read_to_string(seat_project.join("gita/repos.csv")).unwrap();
    assert!(csv.contains(&*seat.to_string_lossy()), "{csv}");
    assert_eq!(
        git_in(
            &seat_project,
            &["status", "--porcelain", "--untracked-files=all"]
        ),
        ""
    );
    let doctor = text(
        &common::rwv()
            .args(["doctor"])
            .current_dir(&seat)
            .output()
            .unwrap(),
    );
    assert!(!doctor.contains("gita/repos.csv"), "{doctor}");
}

#[test]
fn a_tracked_repos_csv_is_untracked_by_the_next_materialization() {
    let w = weave();
    succeeded(&run(&w, &["integration", "set-enabled", "gita", "true"]));
    git_in(project(&w), &["add", "-f", "gita/repos.csv"]);
    git_in(project(&w), &["commit", "-qm", "repos.csv, tracked"]);
    assert!(tracked(&w).contains("gita/repos.csv"));

    let said = succeeded(&run(&w, &["materialize"]));

    assert!(!tracked(&w).contains("gita/repos.csv"), "{said}");
    assert!(project(&w).join("gita/repos.csv").is_file(), "{said}");
    assert_eq!(status(&w), "", "{said}");
}

/// A `.code-workspace` holding an exclude key the integration no longer
/// derives, committed: the drift `doctor --fix` repairs.
fn workspace_file_with_a_stale_key(w: &PushWorkspace) -> std::path::PathBuf {
    succeeded(&run(
        w,
        &["integration", "set-enabled", "vscode-workspace", "true"],
    ));
    let file = project(w).join(WORKSPACE_FILE);
    let mut doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    doc["rwv.generated"]["files.exclude"]
        .as_array_mut()
        .unwrap()
        .push("projects/other".into());
    doc["settings"]["files.exclude"]["projects/other"] = true.into();
    std::fs::write(&file, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
    git_in(project(w), &["commit", "-qam", "a key the scan once wrote"]);
    file
}

/// `doctor --fix` commits what it regenerates, in one commit naming the
/// finding, and leaves the repo clean.
#[test]
fn doctor_fix_commits_its_regeneration_naming_the_finding() {
    let w = weave();
    let file = workspace_file_with_a_stale_key(&w);
    let before = commits(&w);

    let said = succeeded(&run(&w, &["doctor", "--fix"]));

    assert!(!std::fs::read_to_string(&file)
        .unwrap()
        .contains("projects/other"));
    assert_eq!(commits(&w), before + 1, "{said}");
    let message = git_in(project(&w), &["log", "-1", "--format=%B"]);
    assert!(
        message.contains("managed-file-drift: vscode-workspace")
            && message.contains(WORKSPACE_FILE),
        "{message}"
    );
    assert_eq!(status(&w), "", "{said}");
}

/// A regenerated file that also held edits of the operator's keeps the
/// regeneration uncommitted, and `doctor --fix` says so.
#[test]
fn doctor_fix_leaves_a_regenerated_file_holding_operator_edits_uncommitted() {
    let w = weave();
    let file = workspace_file_with_a_stale_key(&w);
    let mut doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    doc["settings"]["editor.tabSize"] = 7.into();
    std::fs::write(&file, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
    let before = commits(&w);

    let said = succeeded(&run(&w, &["doctor", "--fix"]));

    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        !text.contains("projects/other") && text.contains("editor.tabSize"),
        "{text}"
    );
    assert_eq!(commits(&w), before, "{said}");
    assert!(said.contains("left uncommitted"), "{said}");
    assert!(status(&w).contains(WORKSPACE_FILE), "{}", status(&w));
}

#[test]
fn enabling_an_integration_beside_its_enabled_rival_refuses_naming_the_swap() {
    let w = weave();
    let before = commits(&w);

    let pnpm = run(
        &w,
        &["integration", "set-enabled", "pnpm-workspaces", "true"],
    );
    let said = common::cli::refused(
        &pnpm,
        repoweave::refusal::RefusalKind::RivalIntegrationsEnabled,
    );
    assert!(
        said.contains("rwv integration swap npm-workspaces pnpm-workspaces"),
        "{said}"
    );
    assert_eq!(commits(&w), before, "nothing was committed");
    assert_eq!(status(&w), "");

    succeeded(&run(
        &w,
        &["integration", "swap", "npm-workspaces", "pnpm-workspaces"],
    ));
    let before = commits(&w);

    let npm = run(
        &w,
        &["integration", "set-enabled", "npm-workspaces", "true"],
    );
    let said = common::cli::refused(
        &npm,
        repoweave::refusal::RefusalKind::RivalIntegrationsEnabled,
    );
    assert!(
        said.contains("rwv integration swap pnpm-workspaces npm-workspaces"),
        "the rivalry pnpm declares binds npm too: {said}"
    );
    assert_eq!(commits(&w), before, "nothing was committed");
}

#[test]
fn rivals_enabled_by_hand_are_named_by_doctor_and_withhold_the_hooks() {
    let w = weave();
    let manifest = project(&w).join("rwv.toml");
    let mut both = std::fs::read_to_string(&manifest).unwrap();
    both.push_str("\n[integrations.pnpm-workspaces]\nenabled = true\n");
    std::fs::write(&manifest, both).unwrap();

    let doctor = run(&w, &["doctor", "--json"]);
    let report: serde_json::Value =
        serde_json::from_slice(&doctor.stdout).expect("doctor --json emits a JSON report");
    let named = report["issues"]
        .as_array()
        .expect("a doctor report carries an issues array")
        .iter()
        .find(|issue| issue["kind"] == "config-rejected")
        .unwrap_or_else(|| panic!("no config-rejected finding:\n{}", text(&doctor)));
    let message = named["message"].as_str().unwrap();
    assert!(
        message.contains("rwv integration set-enabled pnpm-workspaces false")
            && message.contains("rwv integration set-enabled npm-workspaces false"),
        "{message}"
    );

    let materialize = run(&w, &["materialize"]);
    common::cli::refused(
        &materialize,
        repoweave::refusal::RefusalKind::RivalIntegrationsEnabled,
    );

    succeeded(&run(
        &w,
        &["integration", "set-enabled", "npm-workspaces", "false"],
    ));
    succeeded(&run(&w, &["materialize"]));
}

/// pnpm keeps its install state beside the lockfile `lockfileDir:` puts in the
/// project directory; that state is this weave's own, never the project's.
#[cfg(unix)]
#[test]
fn pnpm_install_state_in_the_project_directory_stays_out_of_the_project_repo() {
    let w = weave();
    std::fs::write(
        w.workspace.join(APP).join("package.json"),
        "{\"name\": \"app\", \"version\": \"1.0.0\"}\n",
    )
    .unwrap();
    let bin = w.workspace.parent().unwrap().join("pnpm-bin");
    std::fs::create_dir_all(&bin).unwrap();
    common::write_executable(
        &bin.join("pnpm"),
        "#!/bin/sh\n[ \"$1\" = --version ] && echo 12.0.0 && exit 0\n\
         dir=$(sed -n 's/^lockfileDir: //p' projects/proj/pnpm-workspace.yaml)\n\
         mkdir -p \"$dir/node_modules\" && : > \"$dir/node_modules/.modules.yaml\" && : > \"$dir/pnpm-lock.yaml\"\n",
    );
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let with_pnpm = |args: &[&str]| {
        common::rwv()
            .args(args)
            .current_dir(&w.workspace)
            .env("PATH", &path)
            .output()
            .expect("rwv runs")
    };

    succeeded(&with_pnpm(&[
        "integration",
        "set-enabled",
        "npm-workspaces",
        "false",
    ]));
    let said = succeeded(&with_pnpm(&[
        "integration",
        "set-enabled",
        "pnpm-workspaces",
        "true",
    ]));

    assert!(
        project(&w).join("node_modules/.modules.yaml").is_file(),
        "the shim stands in for pnpm's install:\n{said}"
    );
    let left = git_in(
        project(&w),
        &[
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--",
            "node_modules",
        ],
    );
    assert_eq!(left, "", "{said}");
}

/// A checkout that converts line endings holds the tracked `gita/groups.csv`
/// with CRLF: the same content rwv generates, so a workweave made there
/// reads no drift.
#[test]
fn gita_groups_csv_checked_out_with_crlf_is_not_drift() {
    let w = weave();
    succeeded(&run(&w, &["integration", "set-enabled", "gita", "true"]));
    git_in(project(&w), &["config", "core.autocrlf", "true"]);

    let said = succeeded(&run(
        &w,
        &["workweave", "create", "--project", "proj", "seat"],
    ));

    assert!(!said.contains("drift"), "{said}");
    let seat = w
        .workspace
        .parent()
        .unwrap()
        .join(".workweaves")
        .join("proj--seat");
    let groups = std::fs::read(
        seat.join("projects")
            .join(&w.project_name)
            .join("gita/groups.csv"),
    )
    .unwrap();
    assert!(
        groups.windows(2).any(|pair| pair == b"\r\n"),
        "fixture check: the checkout converts line endings: {groups:?}"
    );
}

#[test]
fn swap_turns_the_incumbent_off_and_its_rival_on_in_one_commit() {
    let w = weave();
    let before = commits(&w);

    succeeded(&run(
        &w,
        &["integration", "swap", "npm-workspaces", "pnpm-workspaces"],
    ));

    assert_eq!(commits(&w), before + 1, "one commit for the whole swap");
    let manifest = committed_manifest(&w);
    assert!(
        manifest.contains("[integrations.npm-workspaces]"),
        "{manifest}"
    );
    assert!(
        manifest.contains("[integrations.pnpm-workspaces]"),
        "{manifest}"
    );
    assert_eq!(status(&w), "");
}

#[test]
fn swap_refuses_two_integrations_that_are_not_rivals_and_commits_nothing() {
    let w = weave();
    let before = commits(&w);

    let out = run(&w, &["integration", "swap", "npm-workspaces", "go-work"]);
    let said = common::cli::refused(
        &out,
        repoweave::refusal::RefusalKind::IntegrationSwapUnavailable,
    );
    assert!(said.contains("not rivals"), "{said}");
    assert!(said.contains("set-enabled"), "{said}");
    assert_eq!(commits(&w), before);
    assert_eq!(status(&w), "");
}

#[test]
fn swap_refuses_rivals_neither_of_which_is_on() {
    let w = weave();
    succeeded(&run(
        &w,
        &["integration", "set-enabled", "npm-workspaces", "false"],
    ));
    let before = commits(&w);

    let out = run(
        &w,
        &["integration", "swap", "npm-workspaces", "pnpm-workspaces"],
    );
    let said = common::cli::refused(
        &out,
        repoweave::refusal::RefusalKind::IntegrationSwapUnavailable,
    );
    assert!(said.contains("nothing to swap"), "{said}");
    assert_eq!(commits(&w), before);
}

#[test]
fn swap_of_a_swapped_pair_changes_nothing() {
    let w = weave();
    succeeded(&run(
        &w,
        &["integration", "swap", "npm-workspaces", "pnpm-workspaces"],
    ));
    let before = commits(&w);

    let said = succeeded(&run(
        &w,
        &["integration", "swap", "npm-workspaces", "pnpm-workspaces"],
    ));
    assert!(said.contains("already off"), "{said}");
    assert_eq!(commits(&w), before);
}

#[test]
fn the_printed_set_enabled_turns_one_of_two_non_rivals_on_by_itself() {
    let w = weave();
    let out = run(&w, &["integration", "swap", "npm-workspaces", "go-work"]);
    let said = common::cli::refused(
        &out,
        repoweave::refusal::RefusalKind::IntegrationSwapUnavailable,
    );
    assert!(
        said.contains("`rwv integration set-enabled <name> <true|false>`"),
        "{said}"
    );

    succeeded(&run(&w, &["integration", "set-enabled", "go-work", "true"]));

    assert!(committed_manifest(&w).contains("[integrations.go-work]"));
    assert_eq!(status(&w), "");
}

#[test]
fn the_printed_set_enabled_lets_the_refused_swap_then_succeed() {
    let w = weave();
    succeeded(&run(
        &w,
        &["integration", "set-enabled", "npm-workspaces", "false"],
    ));
    let out = run(
        &w,
        &["integration", "swap", "npm-workspaces", "pnpm-workspaces"],
    );
    let said = common::cli::refused(
        &out,
        repoweave::refusal::RefusalKind::IntegrationSwapUnavailable,
    );
    assert!(
        said.contains("`rwv integration set-enabled pnpm-workspaces true`"),
        "{said}"
    );

    succeeded(&run(
        &w,
        &["integration", "set-enabled", "pnpm-workspaces", "true"],
    ));

    succeeded(&run(
        &w,
        &["integration", "swap", "npm-workspaces", "pnpm-workspaces"],
    ));
    assert_eq!(status(&w), "");
}
