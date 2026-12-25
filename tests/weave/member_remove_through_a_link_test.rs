//! `rwv member remove --delete` where a link makes the checkout another's too:
//! refused whole, before the manifest is written, naming the link or the other
//! path, and the command it names takes the member out and leaves the clone.
//! A clone that is this weave's alone, on another disk, goes as asked.

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Output;

use repoweave::refusal::RefusalKind;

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

/// The project's commit and what of it is uncommitted.
fn project(root: &Path) -> (String, String) {
    let at = root.join("projects/p");
    (
        common::git_in(&at, &["rev-parse", "HEAD"]),
        common::git_in(&at, &["status", "--porcelain"]),
    )
}

fn run_in_shell(command: &str, dir: &Path) -> Output {
    common::cleared_env::command("sh")
        .args(["-c", command])
        .current_dir(dir)
        .envs(common::git_config_env(&[]))
        .env("PATH", common::path_finding_this_rwv())
        .output()
        .unwrap()
}

/// `member remove <path> --delete` refuses in `root`, saying `why`, with the
/// clone at `clone` and the project as they were; the command it names then
/// takes the member out and leaves the clone.
fn refused_whole(root: &Path, path: &str, clone: &Path, why: &str) {
    std::fs::write(clone.join(".git/info/exclude"), "*.env\n").unwrap();
    refused_with_the_env(root, path, clone, why);
}

fn refused_with_the_env(root: &Path, path: &str, clone: &Path, why: &str) {
    std::fs::write(clone.join("local.env"), "only here\n").unwrap();
    let before = project(root);

    let out = cli::run(&["member", "remove", path, "--delete"], root);

    let said = cli::refused(&out, RefusalKind::SharedCloneReferenced);
    assert!(common::says(&said, why), "{said}");
    assert_eq!(project(root), before, "{said}");
    assert!(clone.join("local.env").is_file(), "{said}");
    let advised = common::advised_command(&said, "rwv ");
    let ran = run_in_shell(&advised, root);
    assert!(ran.status.success(), "{advised}: {}", cli::describe(&ran));
    let manifest = std::fs::read_to_string(root.join("projects/p/rwv.toml")).unwrap();
    assert!(!manifest.contains(&format!("\"{path}\"")), "{manifest}");
    assert!(clone.join("local.env").is_file(), "{advised}");
}

#[test]
fn another_weaves_clone_stays() {
    let tmp = common::tempdir().unwrap();
    origin(tmp.path());
    let other = weave(tmp.path(), "other", None);
    let of_something_else = other.join("local/projects");
    std::fs::create_dir(of_something_else).unwrap();
    let root = weave(tmp.path(), "ws", Some(&other.join("local")));

    let link = format!("a link stands at {}", root.join("local").display());
    refused_whole(&root, LIB, &other.join(LIB), &link);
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
        refused_whole(&root, removed, &root.join(LIB), &why);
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
    std::fs::write(root.join(LIB).join(".git/info/exclude"), "*.env\n").unwrap();
    let seat = |name: &str| tmp.path().join(format!(".workweaves/p--{name}"));
    let (ww, vv) = (seat("ww"), seat("vv"));
    std::fs::rename(ww.join("local"), ww.join("aside")).unwrap();
    symlink(vv.join("local"), ww.join("local")).unwrap();

    let link = format!("a link stands at {}", ww.join("local").display());
    refused_with_the_env(&ww, LIB, &vv.join(LIB), &link);
}

#[test]
fn the_weaves_own_clone_on_another_disk_goes_as_asked() {
    let tmp = common::tempdir().unwrap();
    origin(tmp.path());
    let disk = tmp.path().join("disk/clones");
    let root = weave(tmp.path(), "ws", Some(&disk));
    assert!(disk.join("origins/lib/.git").is_dir());

    cli::succeed(&DELETE, &root);

    assert!(!disk.join("origins/lib").exists());
    assert!(disk.join("origins").is_dir());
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

/// The file is written by the program git starts to ask the remote, after the
/// clone was judged.
#[test]
fn a_file_saved_while_the_remote_is_asked_keeps_the_clone() {
    let tmp = common::tempdir().unwrap();
    origin(tmp.path());
    let root = weave(tmp.path(), "ws", None);
    let clone = root.join(LIB);
    let saved = clone.join("notes.txt");
    let asked = tmp.path().join("asked");
    let script = format!(
        "#!/bin/sh\necho mine > '{}'\nexec git-upload-pack \"$@\"\n",
        saved.display()
    );
    common::write_executable(&asked, &script);
    let program = asked.to_string_lossy();
    common::git_in(&clone, &["config", "remote.origin.uploadpack", &program]);
    let before = project(&root);

    let out = cli::run(&DELETE, &root);

    let said = cli::refused(&out, RefusalKind::ChangedSinceJudged);
    assert!(saved.is_file(), "{said}");
    assert_eq!(project(&root), before, "{said}");
}

/// Each way one weave can share a project of another whose folder of clones it
/// links too, where the other's clone is not the first one's alone.
#[test]
fn a_clone_of_a_weave_that_shares_a_project_stays() {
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

        let link = format!("a link stands at {}", root.join("local").display());
        refused_whole(&root, LIB, &other.join(LIB), &link);
    }
}

/// The weave's clones and its project moved to another disk, the project under
/// another name.
#[test]
fn the_weaves_own_clone_beside_its_own_project_goes_as_asked() {
    let tmp = common::tempdir().unwrap();
    origin(tmp.path());
    let root = weave(tmp.path(), "ws", None);
    let disk = tmp.path().join("disk");
    std::fs::create_dir_all(disk.join("projects")).unwrap();
    for (from, to) in [("local", "local"), ("projects/p", "projects/p-main")] {
        std::fs::rename(root.join(from), disk.join(to)).unwrap();
        symlink(disk.join(to), root.join(from)).unwrap();
    }

    cli::succeed(&DELETE, &root);

    assert!(!disk.join(LIB).exists());
}

#[test]
fn a_link_in_the_members_place_in_another_weave_stays() {
    let tmp = common::tempdir().unwrap();
    origin(tmp.path());
    let other = weave(tmp.path(), "other", None);
    let root = weave(tmp.path(), "ws", Some(&other.join("local")));
    let kept = tmp.path().join("kept");
    std::fs::rename(other.join(LIB), &kept).unwrap();
    symlink(&kept, other.join(LIB)).unwrap();

    let link = format!("a link stands at {}", root.join("local").display());
    refused_whole(&root, LIB, &kept, &link);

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
    let before = project(&root);

    for args in [
        &DELETE[..],
        &[&DELETE[..], &["--delete-shared-clone"]].concat(),
    ] {
        let out = cli::run(args, &root);

        let said = cli::refused(&out, RefusalKind::SharedCloneReferenced);
        assert!(common::names_path(&said, &broken), "{said}");
        assert_eq!(project(&root), before, "{said}");
        assert!(root.join(LIB).join(".git").is_dir(), "{said}");
    }

    std::fs::write(&broken, whole).unwrap();
    cli::succeed(&DELETE, &root);
    assert!(!root.join(LIB).exists());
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
        let before = project(&root);

        for args in [
            &DELETE[..],
            &[&DELETE[..], &["--delete-shared-clone"]].concat(),
        ] {
            let out = cli::run(args, &root);

            let said = cli::refused(&out, RefusalKind::SharedCloneReferenced);
            assert!(common::names_path(&said, &link), "{said}");
            assert_eq!(project(&root), before, "{said}");
            assert!(root.join(LIB).join(".git").is_dir(), "{said}");
        }

        std::fs::rename(&unplugged, &disk).unwrap();
        cli::succeed(&DELETE, &root);
        assert!(!root.join(LIB).exists());
    }
}
