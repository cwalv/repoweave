//! A removed member clone or workweave goes through the weave's trash: moved
//! out of its path, then deleted, and what a killed removal leaves there is
//! deleted by the next removal and by `rwv doctor --fix`.

use std::path::Path;

use crate::common;

const LIB: &str = "github/acme/lib";
const OTHER: &str = "github/acme/other";

fn run(root: &Path, args: &[&str]) -> (bool, String) {
    let out = common::rwv().args(args).current_dir(root).output().unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

/// What a removal of `github/acme/gone` killed after its move leaves: the
/// tree in the trash beside it, with the path it was moved from.
fn abandon(root: &Path) -> std::path::PathBuf {
    let slot = root.join("github/acme/.rwv-trash/gone-1-2");
    std::fs::create_dir_all(slot.join("tree/nested")).unwrap();
    std::fs::write(slot.join("tree/nested/file"), "left by a killed removal").unwrap();
    std::fs::write(
        slot.join("from"),
        root.join("github/acme/gone").to_string_lossy().as_bytes(),
    )
    .unwrap();
    slot
}

#[test]
fn a_removed_clone_leaves_neither_its_path_nor_the_trash() {
    let ws = common::build_workspace("app", &[(LIB, "owned"), (OTHER, "owned")]);
    let root = ws.workspace.clone();
    let (ok, said) = run(&root, &["member", "remove", LIB, "--delete"]);
    assert!(ok, "{said}");
    assert!(!root.join(LIB).exists());
    assert!(!root.join("github/acme/.rwv-trash").exists(), "{said}");
}

#[cfg(unix)]
#[test]
fn a_removal_beside_a_link_named_as_the_trash_leaves_what_it_leads_to_as_it_was() {
    let ws = common::build_workspace("app", &[(LIB, "owned"), (OTHER, "owned")]);
    let root = ws.workspace.clone();
    let made = ["workweave", "create", "--project", "app", "ww"];
    assert!(run(&root, &made).0);
    let theirs = root.with_file_name("theirs");
    std::fs::create_dir(&theirs).unwrap();
    std::fs::write(theirs.join("photo"), "only here").unwrap();
    let before = common::unchanged::everything(&theirs);
    let seats = root.with_file_name(".workweaves");
    for beside in [root.join("github/acme"), seats.clone()] {
        std::os::unix::fs::symlink(&theirs, beside.join(".rwv-trash")).unwrap();
    }

    let delete = ["workweave", "delete", "ww"];
    let remove = ["member", "remove", LIB, "--delete"];
    for args in [&delete[..], &remove[..]] {
        let (ok, said) = run(&root, args);
        assert!(ok, "{said}");
        common::unchanged::assert_unchanged(&before, &theirs, &said);
    }
    assert!(!root.join(LIB).exists());
    assert!(!seats.join("app--ww").exists());
}

#[test]
fn doctor_reports_what_a_killed_removal_left_and_fix_deletes_it() {
    let ws = common::build_workspace("app", &[(LIB, "owned")]);
    let root = ws.workspace.clone();
    let left = abandon(&root);

    let (_, said) = run(&root, &["doctor"]);
    assert!(said.contains("abandoned-trash"), "{said}");
    assert!(
        said.contains("github/acme/gone"),
        "the finding names where it was moved from: {said}"
    );
    assert!(said.contains("`rwv doctor --fix` deletes it"), "{said}");

    let (ok, said) = run(&root, &["doctor", "--fix"]);
    assert!(ok, "{said}");
    assert!(said.contains("[fixed] core: abandoned-trash"), "{said}");
    assert!(!left.exists() && !root.join("github/acme/.rwv-trash").exists());
    let (_, said) = run(&root, &["doctor"]);
    assert!(!said.contains("abandoned-trash"), "{said}");
}

#[test]
fn the_next_removal_deletes_what_a_killed_one_left() {
    let ws = common::build_workspace("app", &[(LIB, "owned"), (OTHER, "owned")]);
    let root = ws.workspace.clone();
    abandon(&root);
    let (ok, said) = run(&root, &["member", "remove", OTHER, "--delete"]);
    assert!(ok, "{said}");
    assert!(!root.join("github/acme/.rwv-trash").exists(), "{said}");
}
