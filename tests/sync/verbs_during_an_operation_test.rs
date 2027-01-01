//! While an operation is recorded in a workspace, or leases it, every verb
//! but the ones `rwv` lets run there refuses before it changes anything: in
//! the landing's source, in the target it leases, and in a stopped sync.
//!
//! The verbs swept are the ones the dispatch table decides as refused, read
//! from the library, so a verb added to that list is swept here too and needs
//! a sample invocation below before this file passes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use repoweave::cli::during_op::{decided, DuringAnOperation};
use repoweave::refusal::RefusalKind;

use crate::common;
use crate::common::cli::{describe, refused, run, succeed};

const PROJECT: &str = "app";
const LIB: &str = "local/owner/lib";
const DOCS: &str = "local/owner/docs";

/// One invocation of each refused verb, spelled as the table spells it.
fn sample(spelling: &str) -> Option<Vec<&'static str>> {
    Some(match spelling {
        "activate" => vec!["activate", PROJECT],
        "adopt" => vec!["adopt", "/nowhere/projects/web"],
        "restore-point drop" => vec!["restore-point", "drop", LIB, "--all"],
        "restore-point restore" => vec!["restore-point", "restore", LIB, "main/none"],
        "restore-point prune" => vec!["restore-point", "prune"],
        "branch create" => vec!["branch", "create", "zz"],
        "branch delete" => vec!["branch", "delete", "zz"],
        "branch rename" => vec!["branch", "rename", "zz"],
        "branch set-history" => vec!["branch", "set-history", "merge"],
        "branch set-mode" => vec!["branch", "set-mode", "declared"],
        "cherry-pick" => vec!["cherry-pick", "HEAD"],
        "clone" => vec!["clone", "file:///nowhere/web.git"],
        "fetch" => vec!["fetch"],
        "init" => vec!["init", "other", "--history", "linear"],
        "land" => vec!["land"],
        "lock" => vec!["lock"],
        "materialize" => vec!["materialize"],
        "member add" => vec!["member", "add", "file:///nowhere/zed.git"],
        "member pin" => vec!["member", "pin", LIB, "HEAD"],
        "member remove" => vec!["member", "remove", DOCS],
        "member move" => vec!["member", "move", DOCS, "--to", "other"],
        "member set-branch" => vec!["member", "set-branch", DOCS, "other"],
        "member split-branch" => vec!["member", "split-branch", DOCS],
        "member set-recurse-submodules" => {
            vec!["member", "set-recurse-submodules", DOCS, "true"]
        }
        "member set-role" => vec!["member", "set-role", DOCS, "reference"],
        "integration set-enabled" => vec!["integration", "set-enabled", "static-files", "true"],
        "integration swap" => vec!["integration", "swap", "npm-workspaces", "pnpm-workspaces"],
        "integration set" => vec!["integration", "set", "static-files", "files", "[]"],
        "member set-url" => vec!["member", "set-url", DOCS, "file:///nowhere/docs.git"],
        "member place" => vec!["member", "place", DOCS],
        "pull" => vec!["pull"],
        "push" => vec!["push"],
        "switch" => vec!["switch", "main"],
        "sync" => vec!["sync"],
        "update" => vec!["update"],
        "workweave" => vec!["workweave", "--hook-mode"],
        "workweave create" => vec!["workweave", "create", "x2"],
        "workweave delete" => vec!["workweave", "delete", "s1"],
        "workweave set-copy" => vec!["workweave", "set-copy", ".env"],
        "workweave set-link" => vec!["workweave", "set-link", ".env"],
        "workweave set-disposable" => vec!["workweave", "set-disposable", "notes"],
        "workweave set-default-create-basedir" => {
            vec!["workweave", "set-default-create-basedir", "elsewhere"]
        }
        _ => return None,
    })
}

fn refused_spellings() -> Vec<&'static str> {
    decided()
        .filter(|(_, decision)| *decision == DuringAnOperation::Refused)
        .map(|(spelling, _)| spelling)
        .collect()
}

struct Weave {
    _tmp: tempfile::TempDir,
    primary: PathBuf,
    seat: PathBuf,
}

fn commit_file(repo: &Path, file: &str, text: &str, message: &str) {
    std::fs::write(repo.join(file), text).unwrap();
    common::git_in(repo, &["add", file]);
    common::git_in(repo, &["commit", "-m", message]);
}

/// A primary with two members and a seat forked from it, both of which have
/// committed to one file of `lib`, the primary relocked: the seat's landing
/// or sync stops on that member's conflict.
fn weave() -> Weave {
    weave_where(true)
}

fn weave_where(conflicting: bool) -> Weave {
    let tmp = common::tempdir().unwrap();
    let primary = tmp.path().join("ws");
    let project = primary.join("projects").join(PROJECT);
    let mut entries = String::new();
    for member in [LIB, DOCS] {
        let upstream = tmp.path().join("upstream").join(member);
        std::fs::create_dir_all(&upstream).unwrap();
        common::git_in(&upstream, &["init", "-b", "main"]);
        commit_file(&upstream, "README.md", "init\n", "initial");
        common::git_in(
            tmp.path(),
            &[
                "clone",
                &common::file_url(&upstream),
                &common::under(&primary, member).to_string_lossy(),
            ],
        );
        entries.push_str(&format!(
            "[repositories.\"{member}\"]\ntype = \"git\"\nurl = \"{}\"\nbranch = \"main\"\nrole = \"owned\"\n",
            common::file_url(&upstream)
        ));
    }
    std::fs::create_dir_all(&project).unwrap();
    common::git_in(&project, &["init", "-b", "main"]);
    common::record_trunk(&project);
    common::set_up_lock_driver(&project);
    std::fs::write(project.join(".gitignore"), "*.code-workspace\n").unwrap();
    std::fs::write(project.join("rwv.toml"), entries).unwrap();
    std::fs::write(primary.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    common::pin_every_member(&primary);
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["commit", "-m", "initial"]);
    succeed(
        &["workweave", "create", "--project", PROJECT, "s1"],
        &primary,
    );
    let seat = tmp
        .path()
        .join(".workweaves")
        .join(format!("{PROJECT}--s1"));
    commit_file(&common::under(&seat, LIB), "c.txt", "seat\n", "seat: lib");
    if conflicting {
        commit_file(
            &common::under(&primary, LIB),
            "c.txt",
            "primary\n",
            "primary: lib",
        );
        succeed(&["lock", "--commit"], &primary);
    }
    Weave {
        _tmp: tmp,
        primary,
        seat,
    }
}

/// Every repo of `workspace` as it stands: each ref of its store, HEAD and
/// what it holds uncommitted, and the op-state files at its root.
fn snapshot(workspace: &Path) -> BTreeMap<String, String> {
    let mut seen = BTreeMap::new();
    for repo in [
        workspace.join("projects").join(PROJECT),
        common::under(workspace, LIB),
        common::under(workspace, DOCS),
    ] {
        let name = repo.display().to_string();
        let git = |args: &[&str]| {
            let out = crate::common::cleared_env::command("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        seen.insert(format!("{name} refs"), git(&["for-each-ref"]));
        seen.insert(format!("{name} HEAD"), git(&["rev-parse", "HEAD"]));
        seen.insert(format!("{name} on"), git(&["symbolic-ref", "-q", "HEAD"]));
        seen.insert(
            format!("{name} status"),
            git(&["status", "--porcelain", "--untracked-files=all"]),
        );
    }
    let mut root: Vec<String> = std::fs::read_dir(workspace)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    root.sort();
    seen.insert("root".to_owned(), root.join(" "));
    seen
}

/// Each refused verb refuses in each of `workspaces` as `kind`, with `names` in its words,
/// and changes nothing.
fn sweep(workspaces: &[&Path], kind: RefusalKind, names: &str) {
    let spellings = refused_spellings();
    assert!(spellings.contains(&"member set-role"));
    for spelling in spellings {
        let args =
            sample(spelling).unwrap_or_else(|| panic!("no sample invocation of `rwv {spelling}`"));
        for workspace in workspaces {
            let before = snapshot(workspace);
            let out = run(&args, workspace);
            assert_eq!(
                out.status.code(),
                Some(1),
                "`rwv {}` in {} must refuse:\n{}",
                args.join(" "),
                workspace.display(),
                describe(&out)
            );
            let said = refused(&out, kind);
            assert!(said.contains(names), "{said}");
            assert_eq!(
                snapshot(workspace),
                before,
                "`rwv {}` in {} changed it",
                args.join(" "),
                workspace.display()
            );
        }
    }
}

#[test]
fn every_writing_verb_refuses_in_a_stopped_landings_source_and_leased_target() {
    let weave = weave();
    let out = run(&["land", "--history", "linear"], &weave.seat);
    assert!(!out.status.success(), "{}", describe(&out));
    assert!(weave.seat.join(".rwv-op").exists());
    assert!(weave.primary.join(common::OP_LEASE).exists());
    sweep(
        &[&weave.seat, &weave.primary],
        RefusalKind::OpInProgress,
        "",
    );
}

#[test]
fn every_writing_verb_refuses_in_a_stopped_sync() {
    let weave = weave();
    let out = run(&["sync", "--history", "linear"], &weave.seat);
    assert!(!out.status.success(), "{}", describe(&out));
    assert!(weave.seat.join(".rwv-op").exists(), "{}", describe(&out));
    sweep(&[&weave.seat], RefusalKind::OpInProgress, "");
}

/// What 0.28.4 leaves of the record of generated files in `workspace`'s `project`.
fn not_migrated(workspace: &Path, project: &str) {
    let dir = workspace.join("projects").join(project);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(".rwv-owned-digests"),
        "{\"generated\": {}, \"surfaced-links\": []}",
    )
    .unwrap();
}

#[test]
fn every_writing_verb_refuses_in_a_weave_that_is_not_migrated() {
    let weave = weave_where(false);
    for workspace in [&weave.primary, &weave.seat] {
        not_migrated(workspace, PROJECT);
    }
    sweep(
        &[&weave.primary, &weave.seat],
        RefusalKind::Unmigrated,
        "rwv doctor --migrate",
    );

    for args in [
        &["status"][..],
        &["log"],
        &["doctor"],
        &["doctor", "--fix"],
        &["restore-point", "list"],
        &["branch", "list"],
        &["workweave", "list"],
        &["push", "--dry-run"],
        &["abort"],
    ] {
        let out = run(args, &weave.primary);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.stdout.is_empty() || !stderr.contains("rwv explain unmigrated"),
            "`rwv {}` must run:\n{}",
            args.join(" "),
            describe(&out)
        );
    }
}

#[test]
fn a_second_project_that_an_earlier_rwv_wrote_to_is_named_by_every_writing_verb_until_migrated() {
    let weave = weave_where(false);
    succeed(&["branch", "set-history", "linear"], &weave.primary);
    succeed(&["doctor", "--migrate"], &weave.primary);
    not_migrated(&weave.primary, "other");
    let other = weave.primary.join("projects/other");
    common::git_in(&other, &["init", "-b", "main"]);
    std::fs::write(other.join("rwv.toml"), "[repositories]\n").unwrap();
    common::git_in(&other, &["add", "rwv.toml"]);
    common::git_in(&other, &["commit", "-m", "initial"]);

    let ledger = other.join(".rwv-owned-digests").display().to_string();
    sweep(&[&weave.primary], RefusalKind::Unmigrated, &ledger);
    succeed(&["doctor", "--migrate"], &weave.primary);
    succeed(&["switch", "main"], &weave.primary);
}

#[test]
fn a_stopped_operation_is_named_before_the_migration_that_waits_for_it() {
    let weave = weave();
    let out = run(&["sync", "--history", "linear"], &weave.seat);
    assert!(!out.status.success(), "{}", describe(&out));
    not_migrated(&weave.seat, PROJECT);
    refused(
        &run(&["switch", "main"], &weave.seat),
        RefusalKind::OpInProgress,
    );
    succeed(&["abort"], &weave.seat);
}

#[test]
fn the_verbs_that_run_during_an_operation_run() {
    let weave = weave();
    let out = run(&["land", "--history", "linear"], &weave.seat);
    assert!(!out.status.success(), "{}", describe(&out));
    for workspace in [&weave.seat, &weave.primary] {
        for args in [
            &["status"][..],
            &["log"],
            &["doctor"],
            &["restore-point", "list"],
            &["branch", "list"],
            &["workweave", "list"],
        ] {
            let out = run(args, workspace);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                !stderr.contains("op-in-progress"),
                "`rwv {}` in {} must run:\n{}",
                args.join(" "),
                workspace.display(),
                describe(&out)
            );
        }
    }
}

/// The words between the backticks after `marker` in `text`.
fn backticked_after<'a>(text: &'a str, marker: &str) -> &'a str {
    let rest = &text[text
        .find(marker)
        .unwrap_or_else(|| panic!("no `{marker}` in:\n{text}"))..];
    let start = rest.find('`').unwrap() + 1;
    let end = start + rest[start..].find('`').unwrap();
    &rest[start..end]
}

fn run_line(line: &str, dir: &Path) -> std::process::Output {
    let words: Vec<&str> = line.split_whitespace().collect();
    assert_eq!(words[0], "rwv", "{line}");
    run(&words[1..], dir)
}

/// A landing killed once it released its target, and the op-stopped
/// line `rwv doctor` prints in that target.
fn landing_killed_at_ending() -> (Weave, String) {
    let weave = weave_where(false);
    let mut land = common::rwv_std();
    land.args(["land", "--history", "linear"])
        .current_dir(&weave.seat);
    let scratch = weave._tmp.path().join("pause-ending");
    drop(
        common::pause::Paused::spawn(land, "ending", &scratch)
            .unwrap_or_else(|e| panic!("the landing reaches ending: {e}")),
    );
    assert!(weave.seat.join(".rwv-op").exists());
    assert!(!weave.primary.join(common::OP_LEASE).exists());
    let doctor = describe(&run(&["doctor"], &weave.primary));
    let finding = doctor
        .lines()
        .find(|l| l.contains(": op-stopped — "))
        .unwrap_or_else(|| panic!("{doctor}"))
        .to_owned();
    (weave, finding)
}

/// `rwv doctor` in the target of a landing killed once it released that
/// target prints a resume line that acts on the landing's source from there.
#[test]
fn doctors_resume_line_runs_from_where_it_printed_it() {
    let (weave, finding) = landing_killed_at_ending();
    let resume = backticked_after(&finding, "Resume with");
    let resumed = run_line(resume, &weave.primary);
    assert!(
        resumed.status.success(),
        "`{resume}`:\n{}",
        describe(&resumed)
    );
    assert!(!weave.seat.join(".rwv-op").exists());
}

/// The same finding's abort line acts on the landing from there too.
#[test]
fn doctors_abort_line_runs_from_where_it_printed_it() {
    let (weave, finding) = landing_killed_at_ending();
    let abort = backticked_after(&finding, "; or ");
    let aborted = run_line(abort, &weave.primary);
    assert!(
        aborted.status.success(),
        "`{abort}`:\n{}",
        describe(&aborted)
    );
    assert!(!weave.seat.join(".rwv-op").exists());
}

/// A workspace a stopped landing leases is mid-operation even though no op
/// record sits in it, so doctor does not judge its checkouts' alignment
/// there: a member the landing may have left detached is the landing's to
/// settle, not a finding of its own.
#[test]
fn doctor_judges_no_alignment_in_a_workspace_a_landing_leases() {
    let weave = weave();
    let out = run(&["land", "--history", "linear"], &weave.seat);
    assert!(!out.status.success(), "{}", describe(&out));
    assert!(weave.primary.join(common::OP_LEASE).exists());
    assert!(!weave.primary.join(".rwv-op").exists());
    common::git_in(common::under(&weave.primary, DOCS), &["switch", "--detach"]);

    let doctor = run(&["doctor", "--json"], &weave.primary);
    let report: serde_json::Value = serde_json::from_slice(&doctor.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", describe(&doctor)));
    let alignment: Vec<&serde_json::Value> = report["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["kind"] == "alignment")
        .collect();
    assert!(alignment.is_empty(), "{alignment:?}");
}
