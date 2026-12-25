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

/// Every file under `dir` with what it holds.
#[cfg(unix)]
fn files_of(dir: &Path) -> Vec<(std::path::PathBuf, String)> {
    let mut files = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(at) = dirs.pop() {
        for entry in std::fs::read_dir(&at).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => dirs.push(path),
                false => files.push((path.clone(), std::fs::read_to_string(&path).unwrap())),
            }
        }
    }
    files.sort();
    files
}

/// The folder the link leads to holds a trash's own form too, as that of
/// another weave does.
#[cfg(unix)]
#[test]
fn a_link_named_as_the_trash_leads_to_nothing_that_goes() {
    let ws = common::build_workspace("app", &[(LIB, "owned"), (OTHER, "owned")]);
    let root = ws.workspace.clone();
    let made = ["workweave", "create", "--project", "app", "ww"];
    assert!(run(&root, &made).0);
    let theirs = root.with_file_name("theirs");
    std::fs::rename(abandon(&root).parent().unwrap(), &theirs).unwrap();
    std::fs::write(theirs.join("photo"), "only here").unwrap();
    let before = files_of(&theirs);
    let seats = root.with_file_name(".workweaves");
    for beside in [root.join("github/acme"), seats.clone()] {
        std::os::unix::fs::symlink(&theirs, beside.join(".rwv-trash")).unwrap();
    }

    let fix = ["doctor", "--all", "--fix"];
    let delete = ["workweave", "delete", "ww"];
    let remove = ["member", "remove", LIB, "--delete"];
    for args in [&fix[..], &delete[..], &remove[..]] {
        let (ok, said) = run(&root, args);
        assert!(ok, "{said}");
        assert_eq!(files_of(&theirs), before, "{said}");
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
