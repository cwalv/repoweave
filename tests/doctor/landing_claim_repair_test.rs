//! Landing claims doctor reports: `claim-owner-unreachable`, whose advice is
//! `rwv doctor --fix`, and `claim-unopenable`, whose advice is manual.

use std::path::{Path, PathBuf};

use crate::common;
use crate::common::cli::succeed;

const PROJECT: &str = "app";
const LIB: &str = "local/owner/lib";
const DOCS: &str = "local/owner/docs";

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

/// A primary with two members and a seat forked from it, the seat holding a
/// commit in `lib` that the primary lacks.
fn weave() -> Weave {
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
    Weave {
        _tmp: tmp,
        primary,
        seat,
    }
}

fn claim_files(primary: &Path) -> Vec<PathBuf> {
    let store = primary
        .join("projects")
        .join(PROJECT)
        .join(".git")
        .join("rwv-landings");
    std::fs::read_dir(store)
        .map(|dirs| {
            dirs.flatten()
                .map(|dir| dir.path().join(".rwv-landing.lock"))
                .filter(|file| file.exists())
                .collect()
        })
        .unwrap_or_default()
}

/// A landing killed after it took its target's claim, whose seat directory is
/// then replaced by an empty directory (a workweave volume that is not
/// mounted), leaves a claim whose owner is a directory that is no workspace.
/// Doctor reports `claim-owner-unreachable` and advises `rwv doctor --fix`;
/// run as printed, it must release the claim. A `--fix` that kept the claim
/// would leave every later landing into the target refusing.
#[test]
fn the_advised_doctor_fix_releases_a_claim_whose_owner_is_not_a_workspace() {
    let weave = weave();
    let mut land = common::rwv_std();
    land.args(["land", "--history", "linear"])
        .current_dir(&weave.seat);
    drop(
        common::pause::Paused::spawn(land, "claimed", &weave._tmp.path().join("pause-claimed"))
            .unwrap_or_else(|e| panic!("the landing reaches claimed: {e}")),
    );
    assert_eq!(
        claim_files(&weave.primary).len(),
        1,
        "the landing holds a claim"
    );

    std::fs::remove_dir_all(&weave.seat).unwrap();
    std::fs::create_dir(&weave.seat).unwrap();

    let before = common::doctor_findings(&weave.primary);
    assert!(
        before
            .iter()
            .any(|f| f.starts_with("claim-owner-unreachable")),
        "doctor reports the claim: {before:?}"
    );
    let report = common::cli::run(&["doctor"], &weave.primary);
    let text = common::cli::describe(&report);
    let advised = common::advised_command(&text, "rwv doctor --fix");
    let ran = common::run_advised(&advised, &weave.primary);
    let ran_text = common::cli::describe(&ran);

    assert!(
        claim_files(&weave.primary).is_empty(),
        "released:\n{ran_text}"
    );
    assert!(
        !common::doctor_findings(&weave.primary)
            .iter()
            .any(|f| f.starts_with("claim-owner-unreachable")),
        "the finding is gone:\n{ran_text}"
    );
}

#[cfg(unix)]
fn the_claim_file(primary: &Path) -> PathBuf {
    claim_files(primary)
        .pop()
        .expect("the landing holds a claim")
}

fn unopenable_findings(primary: &Path) -> Vec<String> {
    common::doctor_findings(primary)
        .into_iter()
        .filter(|f| f.starts_with("claim-unopenable"))
        .collect()
}

/// A claim file that this user may not read cannot be told whose it is.
/// Doctor reports `claim-unopenable`; its advice for that case is to make the
/// file readable. Done, doctor reads the claim and the finding is gone. A
/// finding that outlived the permission would keep refusing every landing
/// into the target.
#[cfg(unix)]
#[test]
fn a_claim_made_readable_is_no_longer_unopenable() {
    use std::os::unix::fs::PermissionsExt;
    let weave = weave();
    let mut land = common::rwv_std();
    land.args(["land", "--history", "linear"])
        .current_dir(&weave.seat);
    drop(
        common::pause::Paused::spawn(land, "claimed", &weave._tmp.path().join("pause-claimed"))
            .unwrap_or_else(|e| panic!("the landing reaches claimed: {e}")),
    );
    let claim = the_claim_file(&weave.primary);
    std::fs::set_permissions(&claim, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&claim).is_ok() {
        return;
    }

    assert_eq!(unopenable_findings(&weave.primary).len(), 1);
    let text = common::cli::describe(&common::cli::run(&["doctor"], &weave.primary));
    assert!(
        text.contains("make the file readable to this one"),
        "doctor advises making it readable:\n{text}"
    );

    std::fs::set_permissions(&claim, std::fs::Permissions::from_mode(0o644)).unwrap();

    assert_eq!(unopenable_findings(&weave.primary), Vec::<String>::new());
}

/// Where the claim's path holds something that is not a file, doctor reports
/// `claim-unopenable` and advises removing it. Removed, the finding is gone.
#[test]
fn a_directory_where_the_claim_belongs_is_cleared_by_removing_it() {
    let weave = weave();
    let claims = weave
        .primary
        .join("projects")
        .join(PROJECT)
        .join(".git")
        .join("rwv-landings")
        .join("0");
    let stand_in = claims.join(".rwv-landing.lock");
    std::fs::create_dir_all(&stand_in).unwrap();

    assert_eq!(unopenable_findings(&weave.primary).len(), 1);
    let text = common::cli::describe(&common::cli::run(&["doctor"], &weave.primary));
    assert!(
        text.contains("If what stands there is not a file, rwv did not put it there: remove it"),
        "doctor advises removing it:\n{text}"
    );

    std::fs::remove_dir(&stand_in).unwrap();

    assert_eq!(unopenable_findings(&weave.primary), Vec::<String>::new());
}
