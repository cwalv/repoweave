//! A verb that moves pins writes `rwv.lock` before it regenerates, so the
//! generation it records names the lock the verb leaves behind.
//!
//! The cargo-workspace lock records the `rwv.lock` it was derived from. A verb
//! that ran the hook first and wrote the pin after left that record stale the
//! moment it finished: `rwv doctor` then reported `derived-state-stale` on a
//! weave nothing had touched since. These drive the three verbs that move a
//! pin as part of an authoring change, with the real `cargo` the crate builds
//! with, and read doctor's advisories right after each.

use std::path::{Path, PathBuf};

use crate::common;

const PROJECT: &str = "demo";

fn crate_origin(tmp: &Path, name: &str) -> String {
    let work = tmp.join(format!("work-{name}"));
    std::fs::create_dir_all(work.join("src")).unwrap();
    std::fs::write(
        work.join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
    )
    .unwrap();
    std::fs::write(work.join("src/lib.rs"), "").unwrap();
    common::git_in(&work, &["init", "-q", "--initial-branch=main"]);
    common::git_in(&work, &["add", "-A"]);
    common::commit_staged(&work, "crate");
    let bare = tmp.join(format!("origins/acme/{name}.git"));
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    common::git_in(
        tmp,
        &[
            "clone",
            "-q",
            "--bare",
            work.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );
    common::file_url(&bare)
}

fn rwv(ws: &Path, args: &[&str]) {
    let out = common::rwv().args(args).current_dir(ws).output().unwrap();
    assert!(
        out.status.success(),
        "rwv {args:?}: {}",
        common::cli::describe(&out)
    );
}

fn stale_advisories(ws: &Path) -> Vec<serde_json::Value> {
    let out = common::rwv()
        .args(["doctor", "--json"])
        .current_dir(ws)
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    json["advisories"]
        .as_array()
        .expect("advisories is an array")
        .iter()
        .filter(|a| a["kind"] == "derived-state-stale")
        .cloned()
        .collect()
}

fn weave(tmp: &Path) -> PathBuf {
    let ws = tmp.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    rwv(&ws, &["init", PROJECT, "--history", "linear"]);
    ws
}

/// `rwv member add` of a crate: the lock it regenerates records the pin the
/// add gives the member. Catches a pin written after the hook ran.
#[test]
fn member_add_leaves_no_stale_generation() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());

    rwv(&ws, &["member", "add", &crate_origin(tmp.path(), "alpha")]);

    assert_eq!(stale_advisories(&ws), Vec::<serde_json::Value>::new());
}

/// `rwv member add` over an entry written into `rwv.toml` by hand finishes it:
/// it clones the crate, gives it its first pin and regenerates. The lock it
/// regenerates records that pin. Catches the finishing path writing the pin
/// after the hook, which the plain add does not exercise.
#[test]
fn member_add_finishing_a_hand_added_entry_leaves_no_stale_generation() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());
    let url = crate_origin(tmp.path(), "alpha");
    let manifest = ws.join(format!("projects/{PROJECT}/rwv.toml"));
    let mut text = std::fs::read_to_string(&manifest).unwrap();
    text.push_str(&format!(
        "\n[repositories.\"local/acme/alpha\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\nrole = \"owned\"\n"
    ));
    std::fs::write(&manifest, text).unwrap();

    rwv(&ws, &["member", "add", &url]);

    assert!(ws.join("local/acme/alpha/Cargo.toml").is_file());
    let lock = std::fs::read_to_string(ws.join(format!("projects/{PROJECT}/rwv.lock"))).unwrap();
    assert!(lock.contains("local/acme/alpha"), "{lock}");
    assert_eq!(stale_advisories(&ws), Vec::<serde_json::Value>::new());
}

/// `rwv member set-url` of a crate to a mirror of its origin: the lock
/// regenerated records the pin carrying the new url. Catches the url written
/// into the lock after the hook.
#[test]
fn member_set_url_leaves_no_stale_generation() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());
    let url = crate_origin(tmp.path(), "alpha");
    rwv(&ws, &["member", "add", &url]);
    let mirror = tmp.path().join("mirrors/acme/alpha.git");
    std::fs::create_dir_all(mirror.parent().unwrap()).unwrap();
    common::git_in(
        tmp.path(),
        &[
            "clone",
            "-q",
            "--bare",
            tmp.path().join("origins/acme/alpha.git").to_str().unwrap(),
            mirror.to_str().unwrap(),
        ],
    );
    let mirror_url = common::file_url(&mirror);

    rwv(&ws, &["member", "set-url", "local/acme/alpha", &mirror_url]);

    let lock = std::fs::read_to_string(ws.join(format!("projects/{PROJECT}/rwv.lock"))).unwrap();
    assert!(lock.contains("mirrors/acme/alpha.git"), "{lock}");
    assert_eq!(stale_advisories(&ws), Vec::<serde_json::Value>::new());
}

/// `rwv member set-branch` of a crate to a branch whose tip is another commit
/// re-pins it by name: the lock regenerated records the new pin. Catches the
/// re-pin written into the lock after the hook.
#[test]
fn member_set_branch_leaves_no_stale_generation() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());
    let url = crate_origin(tmp.path(), "alpha");
    let work = tmp.path().join("work-alpha");
    common::git_in(&work, &["switch", "-q", "-c", "dev"]);
    std::fs::write(work.join("src/lib.rs"), "pub fn dev() {}\n").unwrap();
    common::git_in(&work, &["add", "-A"]);
    common::commit_staged(&work, "dev");
    common::git_in(
        &work,
        &[
            "push",
            "-q",
            tmp.path().join("origins/acme/alpha.git").to_str().unwrap(),
            "dev",
        ],
    );
    rwv(&ws, &["member", "add", &url]);
    let before = std::fs::read_to_string(ws.join(format!("projects/{PROJECT}/rwv.lock"))).unwrap();

    rwv(&ws, &["member", "set-branch", "local/acme/alpha", "dev"]);

    let after = std::fs::read_to_string(ws.join(format!("projects/{PROJECT}/rwv.lock"))).unwrap();
    assert_ne!(before, after, "set-branch moved no pin");
    assert_eq!(stale_advisories(&ws), Vec::<serde_json::Value>::new());
}

/// `rwv branch create --declared --set-branch <m>=dev`, whose entry steps
/// re-pin the crate at `dev`'s tip in the branch's first commit: the lock
/// regenerated records that pin. Catches the entry steps' pins written after
/// the hook.
#[test]
fn branch_create_with_entries_leaves_no_stale_generation() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());
    let url = crate_origin(tmp.path(), "alpha");
    let work = tmp.path().join("work-alpha");
    common::git_in(&work, &["switch", "-q", "-c", "dev"]);
    std::fs::write(work.join("src/lib.rs"), "pub fn dev() {}\n").unwrap();
    common::git_in(&work, &["add", "-A"]);
    common::commit_staged(&work, "dev");
    common::git_in(
        &work,
        &[
            "push",
            "-q",
            tmp.path().join("origins/acme/alpha.git").to_str().unwrap(),
            "dev",
        ],
    );
    rwv(&ws, &["member", "add", &url]);
    rwv(&ws, &["fetch"]);
    let before = std::fs::read_to_string(ws.join(format!("projects/{PROJECT}/rwv.lock"))).unwrap();

    rwv(
        &ws,
        &[
            "branch",
            "create",
            "rel",
            "--declared",
            "--set-branch",
            "local/acme/alpha=dev",
        ],
    );

    let after = std::fs::read_to_string(ws.join(format!("projects/{PROJECT}/rwv.lock"))).unwrap();
    assert_ne!(before, after, "the entry steps moved no pin");
    assert_eq!(stale_advisories(&ws), Vec::<serde_json::Value>::new());
}

/// `rwv member remove` of one of two crates: the lock regenerated without it
/// records the lock without its pin. Catches the pin dropped after the hook.
#[test]
fn member_remove_leaves_no_stale_generation() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());
    rwv(&ws, &["member", "add", &crate_origin(tmp.path(), "alpha")]);
    rwv(&ws, &["member", "add", &crate_origin(tmp.path(), "beta")]);
    assert_eq!(stale_advisories(&ws), Vec::<serde_json::Value>::new());

    rwv(&ws, &["member", "remove", "local/acme/beta"]);

    assert_eq!(stale_advisories(&ws), Vec::<serde_json::Value>::new());
}

/// `rwv member place` of a crate keyed off its placement: the lock
/// regenerated under the new key records the pin re-keyed with it. Catches
/// the pin moved after the hook.
#[test]
fn member_place_leaves_no_stale_generation() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());
    let url = crate_origin(tmp.path(), "alpha");
    let misplaced = "local/elsewhere/alpha";
    common::git_in(&ws, &["clone", "--quiet", &url, misplaced]);
    rwv(&ws, &["member", "add", "--adopt", misplaced]);
    rwv(&ws, &["lock", "--commit"]);
    assert_eq!(stale_advisories(&ws), Vec::<serde_json::Value>::new());

    rwv(&ws, &["member", "place", misplaced]);

    assert!(ws.join("local/acme/alpha/Cargo.toml").is_file());
    assert_eq!(stale_advisories(&ws), Vec::<serde_json::Value>::new());
}
