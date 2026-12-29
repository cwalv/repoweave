//! `rwv member remove --delete` where a link makes the checkout another's too:
//! the member goes off the list, and the clone stays, with the link or the
//! other path named.
//! What a link leads to is never taken away, though it is this weave's alone.

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use crate::common::{self, cli};

const LIB: &str = "local/origins/lib";
const DELETE: [&str; 4] = ["member", "remove", LIB, "--delete"];

fn origin(tmp: &Path) -> PathBuf {
    let bare = tmp.join("origins/lib.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    common::init_bare_repo_with_commit(&bare);
    bare
}

/// A weave whose project `p` owns `lib`; with `local` a link to `clones` where
/// one is given.
fn weave(tmp: &Path, name: &str, clones: Option<&Path>) -> PathBuf {
    let root = tmp.join(name);
    std::fs::create_dir_all(root.join("projects")).unwrap();
    cli::succeed(&["init", "p", "--history", "linear"], &root);
    if let Some(clones) = clones {
        std::fs::create_dir_all(clones).unwrap();
        symlink(clones, root.join("local")).unwrap();
    }
    let url = common::file_url(tmp.join("origins/lib.git"));
    cli::succeed(&["member", "add", &url, "--role", "owned"], &root);
    cli::succeed(&["lock", "--commit"], &root);
    root
}

/// As [`weave`], its folder of clones since replaced by a link to `other`'s.
fn weave_linked_into(tmp: &Path, other: &Path) -> PathBuf {
    let root = weave(tmp, "ws", None);
    std::fs::rename(root.join("local"), tmp.join("replaced")).unwrap();
    symlink(other.join("local"), root.join("local")).unwrap();
    root
}

/// `member remove <path> --delete` in `root` takes the member off the list and
/// leaves the clone at `clone`, saying `why`.
fn stays(root: &Path, path: &str, clone: &Path, why: &str) {
    std::fs::write(clone.join("mine.txt"), "only here\n").unwrap();

    let out = cli::run(&["member", "remove", path, "--delete"], root);

    let said = cli::describe(&out);
    assert_eq!(out.status.code(), Some(3), "{said}");
    assert!(said.contains(why), "{said}");
    assert!(clone.join("mine.txt").is_file(), "{said}");
    let manifest = std::fs::read_to_string(root.join("projects/p/rwv.toml")).unwrap();
    assert!(!manifest.contains(&format!("\"{path}\"")), "{manifest}");
}

#[test]
fn another_weaves_clone_stays() {
    let tmp = common::tempdir().unwrap();
    origin(tmp.path());
    let other = weave(tmp.path(), "other", None);
    let of_something_else = other.join("local/projects");
    std::fs::create_dir(of_something_else).unwrap();
    let root = weave_linked_into(tmp.path(), &other);

    let link = format!("a link stands at {}", root.join("local").display());
    stays(&root, LIB, &other.join(LIB), &link);
}

fn list_the_second_path(root: &Path) {
    let project = root.join("projects/p");
    let manifest = project.join("rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    let (_, entry) = text.split_once(&format!("\"{LIB}\"]")).unwrap();
    let second = format!("{text}\n[repositories.\"second/origins/lib\"]{entry}");
    std::fs::write(&manifest, second).unwrap();
    common::git_in(&project, &["commit", "-qam", "the second path"]);
}

#[test]
fn a_clone_at_two_paths_of_the_weave_stays_by_either() {
    for removed in [LIB, "second/origins/lib"] {
        let tmp = common::tempdir().unwrap();
        origin(tmp.path());
        let root = weave(tmp.path(), "ws", None);
        symlink(root.join("local"), root.join("second")).unwrap();
        list_the_second_path(&root);

        let other = match removed {
            LIB => "second/origins/lib",
            _ => LIB,
        };
        let why = format!("it is the clone at {other} too");
        stays(&root, removed, &root.join(LIB), &why);
    }
}

#[test]
fn a_workweaves_checkout_behind_a_link_stays() {
    let tmp = common::tempdir().unwrap();
    origin(tmp.path());
    let root = weave(tmp.path(), "ws", None);
    for name in ["ww", "vv"] {
        cli::succeed(&["workweave", "create", "--project", "p", name], &root);
    }
    let seat = |name: &str| tmp.path().join(format!(".workweaves/p--{name}"));
    let (ww, vv) = (seat("ww"), seat("vv"));
    std::fs::rename(ww.join("local"), ww.join("aside")).unwrap();
    symlink(vv.join("local"), ww.join("local")).unwrap();

    let link = format!("a link stands at {}", ww.join("local").display());
    stays(&ww, LIB, &vv.join(LIB), &link);
}

#[test]
fn the_weaves_own_clone_on_another_disk_stays() {
    let tmp = common::tempdir().unwrap();
    origin(tmp.path());
    let disk = tmp.path().join("disk/clones");
    let root = weave(tmp.path(), "ws", Some(&disk));

    let link = format!("a link stands at {}", root.join("local").display());
    stays(&root, LIB, &disk.join("origins/lib"), &link);
}

#[test]
fn a_link_at_the_members_own_path_goes_and_the_clone_stays() {
    let tmp = common::tempdir().unwrap();
    origin(tmp.path());
    let root = weave(tmp.path(), "ws", None);
    let kept = tmp.path().join("kept");
    std::fs::rename(root.join(LIB), &kept).unwrap();
    symlink(&kept, root.join(LIB)).unwrap();

    cli::succeed(&DELETE, &root);

    assert!(root.join(LIB).symlink_metadata().is_err());
    assert!(kept.join("README").is_file());
}

/// Each way one weave can share a project of another whose folder of clones it
/// links too, where the other's clone is not the first one's alone.
#[test]
fn a_removal_in_a_weave_whose_project_is_a_link_is_refused_and_the_clone_stays() {
    for shared in [
        "linked to the other's",
        "linked to the other's only one",
        "both linked to a third place",
    ] {
        let tmp = common::tempdir().unwrap();
        origin(tmp.path());
        let other = weave(tmp.path(), "other", None);
        let project = other.join("projects/p");
        if shared == "both linked to a third place" {
            let third = tmp.path().join("third");
            std::fs::rename(&project, &third).unwrap();
            symlink(&third, &project).unwrap();
        } else if shared == "linked to the other's" {
            cli::succeed(&["init", "q", "--history", "linear"], &other);
        }
        let root = tmp.path().join("ws");
        std::fs::create_dir_all(root.join("projects")).unwrap();
        symlink(
            repoweave::path_spelling::resolve(&project).unwrap(),
            root.join("projects/p"),
        )
        .unwrap();
        symlink(other.join("local"), root.join("local")).unwrap();
        cli::succeed(&["activate", "p"], &root);

        let manifest = || std::fs::read_to_string(root.join("projects/p/rwv.toml")).unwrap();
        let before = manifest();

        let out = cli::run(&DELETE, &root);

        let said = cli::describe(&out);
        assert_eq!(out.status.code(), Some(1), "{shared}: {said}");
        assert!(said.contains("is no checkout of its own"), "{said}");
        assert_eq!(manifest(), before);
        assert!(other.join(LIB).join(".git").exists(), "{said}");
    }
}

#[test]
fn a_link_in_the_members_place_in_another_weave_stays() {
    let tmp = common::tempdir().unwrap();
    origin(tmp.path());
    let other = weave(tmp.path(), "other", None);
    let root = weave_linked_into(tmp.path(), &other);
    let kept = tmp.path().join("kept");
    std::fs::rename(other.join(LIB), &kept).unwrap();
    symlink(&kept, other.join(LIB)).unwrap();

    let link = format!("a link stands at {}", root.join("local").display());
    stays(&root, LIB, &kept, &link);

    assert!(other.join(LIB).is_symlink());
}

#[test]
fn a_clone_stays_while_another_projects_manifest_does_not_read() {
    let tmp = common::tempdir().unwrap();
    origin(tmp.path());
    let root = weave(tmp.path(), "ws", None);
    cli::succeed(&["init", "q", "--history", "linear"], &root);
    cli::succeed(&["activate", "p"], &root);
    let broken = root.join("projects/q/rwv.toml");
    let whole = std::fs::read_to_string(&broken).unwrap();
    std::fs::write(&broken, format!("{whole}\n<<<<<<< HEAD\n")).unwrap();

    stays_over(&root, "project q may list it");

    std::fs::write(&broken, whole).unwrap();
    cli::succeed(&DELETE, &root);
    assert!(!root.join(LIB).exists());
}

/// The clone stays, by the first run and by one that finds the member off the
/// list, and `says` tells what could not be read.
fn stays_over(root: &Path, says: &str) {
    for _ in 0..2 {
        let out = cli::run(&DELETE, root);

        let said = cli::describe(&out);
        assert_eq!(out.status.code(), Some(3), "{said}");
        assert!(said.contains(says), "{said}");
        assert!(root.join(LIB).join(".git").is_dir(), "{said}");
    }
}

#[test]
fn a_clone_stays_while_another_projects_disk_is_not_there() {
    for name in ["q", "group/q"] {
        let tmp = common::tempdir().unwrap();
        origin(tmp.path());
        let root = weave(tmp.path(), "ws", None);
        cli::succeed(&["init", name, "--history", "linear"], &root);
        cli::succeed(&["activate", "p"], &root);
        std::fs::create_dir_all(root.join("projects/notes/old")).unwrap();
        let (link, disk) = (root.join("projects").join(name), tmp.path().join("disk"));
        std::fs::rename(&link, &disk).unwrap();
        symlink(&disk, &link).unwrap();
        let unplugged = tmp.path().join("unplugged");
        std::fs::rename(&disk, &unplugged).unwrap();

        stays_over(&root, link.to_str().unwrap());

        std::fs::rename(&unplugged, &disk).unwrap();
        cli::succeed(&DELETE, &root);
        assert!(!root.join(LIB).exists());
    }
}
