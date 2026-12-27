//! A workweave member path that holds a symlink instead of its checkout: what
//! doctor reports and the verb that restores the checkout.

use assert_cmd::Command as AssertCommand;
use std::path::{Path, PathBuf};

use crate::common;

const OWNED_PATH: &str = "github/org/owned";
const LINKED_PATH: &str = "github/org/linked";
const DANGLING_PATH: &str = "github/org/dangling";
const PROJECT: &str = "app";
const SEAT: &str = "seat";

fn rwv() -> AssertCommand {
    common::rwv()
}

fn init_repo(path: &Path, file: &str) -> String {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "-b", "main"]);
    common::git_in(path, &["config", "user.email", "test@test.com"]);
    common::git_in(path, &["config", "user.name", "Test"]);
    std::fs::write(path.join(file), format!("{file}\n")).unwrap();
    common::git_in(path, &["add", "."]);
    common::git_in(path, &["commit", "-m", "initial"]);
    common::git_in(path, &["rev-parse", "HEAD"])
}

fn manifest(members: &[(&str, &Path, &str)]) -> String {
    let entries = members
        .iter()
        .map(|(path, url, role)| {
            format!(
                "[repositories.\"{path}\"]\ntype = \"git\"\nurl = \"file://{url}\"\nbranch = \"main\"\nrole = \"{role}\"\n",
                url = common::url_path(url),
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!("history = \"linear\"\n\n{entries}")
}

fn commit_project(project_dir: &Path, manifest: &str, pins: &[(&str, &Path, &str)]) {
    std::fs::write(project_dir.join("rwv.toml"), manifest).unwrap();
    let urls: Vec<String> = pins
        .iter()
        .map(|(_, url, _)| common::file_url(url))
        .collect();
    let rows: Vec<(&str, &str, &str)> = pins
        .iter()
        .zip(&urls)
        .map(|((path, _, sha), url)| (*path, url.as_str(), *sha))
        .collect();
    common::fixture_lock(project_dir, &rows);
    common::git_in(project_dir, &["add", "rwv.toml", "rwv.lock"]);
    common::git_in(project_dir, &["commit", "-m", "manifest and lock"]);
}

struct Weave {
    seat: PathBuf,
    linked_canonical: PathBuf,
    dangling_canonical: PathBuf,
    /// Where the dangling link points: the canonical clone's path under the
    /// weave root it lived at before the move.
    moved_from: PathBuf,
    linked_pin: String,
    dangling_pin: String,
}

/// A workweave created while its project listed only the owned member, whose
/// manifest and lock then gained two `reference` members materialized the
/// way older releases did it: as absolute symlinks.
fn unmigrated_weave(tmp: &Path) -> Weave {
    let primary = tmp.join("primary");
    std::fs::create_dir_all(primary.join("github/org")).unwrap();
    let owned = primary.join(OWNED_PATH);
    let owned_pin = init_repo(&owned, "OWNED");
    let linked_canonical = primary.join(repoweave::path_spelling::native_relative(LINKED_PATH));
    let linked_pin = init_repo(&linked_canonical, "LINKED");
    let dangling_canonical = primary.join(repoweave::path_spelling::native_relative(DANGLING_PATH));
    let dangling_pin = init_repo(&dangling_canonical, "DANGLING");

    let project_dir = primary.join("projects").join(PROJECT);
    init_repo(&project_dir, "PLACEHOLDER");
    common::set_up_lock_driver(&project_dir);
    common::git_in(&project_dir, &["add", ".gitattributes"]);
    commit_project(
        &project_dir,
        &manifest(&[(OWNED_PATH, &owned, "owned")]),
        &[(OWNED_PATH, &owned, &owned_pin)],
    );
    common::record_trunk(&project_dir);
    std::fs::write(primary.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();

    rwv()
        .args(["workweave", "create", "--project", PROJECT, SEAT])
        .current_dir(&primary)
        .assert()
        .success();
    let seat = tmp.join(".workweaves").join(format!("{PROJECT}--{SEAT}"));

    let all = manifest(&[
        (OWNED_PATH, &owned, "owned"),
        (LINKED_PATH, &linked_canonical, "reference"),
        (DANGLING_PATH, &dangling_canonical, "reference"),
    ]);
    let pins = [
        (OWNED_PATH, owned.as_path(), owned_pin.as_str()),
        (LINKED_PATH, linked_canonical.as_path(), linked_pin.as_str()),
        (
            DANGLING_PATH,
            dangling_canonical.as_path(),
            dangling_pin.as_str(),
        ),
    ];
    commit_project(&project_dir, &all, &pins);
    commit_project(&seat.join("projects").join(PROJECT), &all, &pins);

    let moved_from = tmp
        .join("weaveroot")
        .join(repoweave::path_spelling::native_relative(DANGLING_PATH));
    std::fs::create_dir_all(seat.join("github/org")).unwrap();
    repoweave::symlink::create(
        &linked_canonical,
        &seat.join(LINKED_PATH),
        repoweave::symlink::LinkTarget::Directory,
    )
    .unwrap();
    repoweave::symlink::create(
        &moved_from,
        &seat.join(DANGLING_PATH),
        repoweave::symlink::LinkTarget::Directory,
    )
    .unwrap();
    assert!(
        seat.join(LINKED_PATH).exists() && !seat.join(DANGLING_PATH).exists(),
        "fixture: one link resolves and one dangles"
    );

    Weave {
        seat,
        linked_canonical,
        dangling_canonical,
        moved_from,
        linked_pin,
        dangling_pin,
    }
}

/// Every ref and the checkout of a canonical clone.
fn canonical_state(canonical: &Path) -> (String, String, String) {
    (
        common::git_in(
            canonical,
            &["for-each-ref", "--format=%(refname) %(objectname)"],
        ),
        common::git_in(canonical, &["rev-parse", "HEAD"]),
        common::git_in(canonical, &["status", "--porcelain"]),
    )
}

fn store_of(checkout: &Path) -> PathBuf {
    let common_dir = common::git_in(checkout, &["rev-parse", "--git-common-dir"]);
    repoweave::path_spelling::resolve(&checkout.join(common_dir)).unwrap()
}

fn assert_worktree_at(checkout: &Path, canonical: &Path, pin: &str) {
    assert!(
        !checkout.is_symlink(),
        "{} is still a symlink",
        checkout.display()
    );
    assert!(
        checkout.join(".git").is_file(),
        "{} must be a linked worktree",
        checkout.display()
    );
    assert_eq!(
        store_of(checkout),
        repoweave::path_spelling::resolve(&canonical.join(".git")).unwrap(),
        "{} must link into its canonical clone's store",
        checkout.display()
    );
    assert_eq!(
        common::checkout_ref(checkout),
        None,
        "a reference member sits detached at its pin, its branch being checked out in the primary"
    );
    assert_eq!(common::git_in(checkout, &["rev-parse", "HEAD"]), pin);
}

/// The `workweave-drift` records `rwv doctor --json` emits, as
/// `(path, sub_kind)`.
fn drift_records(seat: &Path) -> Vec<(String, String)> {
    let out = rwv()
        .args(["doctor", "--json"])
        .current_dir(seat)
        .output()
        .unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "doctor --json must print JSON ({e}); stdout:\n{}",
            String::from_utf8_lossy(&out.stdout)
        )
    });
    let mut records: Vec<(String, String)> = doc["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["kind"] == "workweave-drift")
        .map(|v| {
            (
                v["path"].as_str().unwrap().to_owned(),
                v["sub_kind"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    records.sort();
    records
}

#[test]
fn a_link_at_a_member_path_stays_and_once_moved_away_update_makes_the_checkout() {
    let tmp = common::tempdir().unwrap();
    let weave = unmigrated_weave(tmp.path());
    let linked_before = canonical_state(&weave.linked_canonical);
    let dangling_before = canonical_state(&weave.dangling_canonical);

    let before = drift_records(&weave.seat);
    assert_eq!(
        before,
        vec![
            (DANGLING_PATH.to_owned(), "link-in-place".to_owned()),
            (LINKED_PATH.to_owned(), "link-in-place".to_owned()),
        ],
        "a link holds no checkout, whether it resolves or dangles"
    );
    let topology = rwv()
        .args(["doctor"])
        .current_dir(&weave.seat)
        .output()
        .unwrap();
    assert!(
        !String::from_utf8_lossy(&topology.stdout).contains("standalone-in-workweave"),
        "a link is not a second store"
    );

    let links = [
        (LINKED_PATH, &weave.linked_canonical),
        (DANGLING_PATH, &weave.moved_from),
    ];
    let run = |args: &[&str], code: i32| {
        let out = rwv()
            .args(args)
            .current_dir(&weave.seat)
            .output()
            .unwrap();
        let said = common::cli::describe(&out);
        assert_eq!(out.status.code(), Some(code), "{said}");
        said
    };
    for (args, code) in [(&["doctor", "--fix"][..], 1), (&["update"], 3)] {
        let said = run(args, code);
        for (path, target) in links {
            let slot = common::under(&weave.seat, path);
            assert_eq!(&std::fs::read_link(&slot).unwrap(), target, "{said}");
            assert!(said.contains(&slot.display().to_string()), "{said}");
        }
        let settled = canonical_state(&weave.linked_canonical);
        assert_eq!(settled, linked_before, "{said}");
    }
    let line = common::advised_command(&run(&["doctor"], 1), "rwv update");
    for (path, _) in links {
        std::fs::remove_file(common::under(&weave.seat, path)).unwrap();
    }
    let out = common::run_advised(&line, &weave.seat);
    assert!(out.status.success(), "{}", common::cli::describe(&out));

    assert_worktree_at(
        &weave.seat.join(LINKED_PATH),
        &weave.linked_canonical,
        &weave.linked_pin,
    );
    assert_worktree_at(
        &weave.seat.join(DANGLING_PATH),
        &weave.dangling_canonical,
        &weave.dangling_pin,
    );
    assert!(
        !weave.moved_from.exists(),
        "nothing may be created where the dangling link pointed"
    );
    for (canonical, before) in [
        (&weave.linked_canonical, linked_before),
        (&weave.dangling_canonical, dangling_before),
    ] {
        let after = canonical_state(canonical);
        assert_eq!(
            (&after.1, &after.2),
            (&before.1, &before.2),
            "the canonical clone's checkout is not touched"
        );
    }
    assert_eq!(drift_records(&weave.seat), vec![]);
}
