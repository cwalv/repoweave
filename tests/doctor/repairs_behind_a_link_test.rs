//! `rwv doctor --fix` where a member's folder is a link: what stands behind it
//! in another weave or another workweave is left byte for byte, and the link
//! is named; a folder of the weave's own on another disk is repaired as if it
//! stood in the weave.

use std::collections::BTreeMap;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::common::{self, cli};

const FOLDER: &str = "local/origins";

struct Weave {
    tmp: tempfile::TempDir,
    root: PathBuf,
}

impl Weave {
    /// Project `p` with the owned member `lib` and the reference member `docs`,
    /// and its workweaves `ww` and `vv`.
    fn new() -> Self {
        let tmp = common::tempdir().unwrap();
        for name in ["lib", "docs"] {
            let bare = tmp.path().join(format!("origins/{name}.git"));
            std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
            common::init_bare_repo_with_commit(&bare);
        }
        let root = a_weave(tmp.path(), "ws");
        for name in ["ww", "vv"] {
            cli::succeed(&["workweave", "create", "--project", "p", name], &root);
        }
        Self { tmp, root }
    }

    fn seat(&self, name: &str) -> PathBuf {
        self.tmp.path().join(format!(".workweaves/p--{name}"))
    }
}

fn a_weave(tmp: &Path, name: &str) -> PathBuf {
    let root = tmp.join(name);
    std::fs::create_dir_all(root.join("projects")).unwrap();
    cli::succeed(&["init", "p", "--history", "linear"], &root);
    for (member, role) in [("lib", "owned"), ("docs", "reference")] {
        let url = common::file_url(tmp.join(format!("origins/{member}.git")));
        cli::succeed(&["member", "add", &url, "--role", role], &root);
    }
    cli::succeed(&["lock", "--commit"], &root);
    assert!(root.join(FOLDER).join("lib/.git").is_dir());
    root
}

/// Put `workspace`'s folder of members aside and a link to `to` in its place.
fn link_its_folder(workspace: &Path, to: &Path) {
    let folder = workspace.join(FOLDER);
    std::fs::rename(&folder, workspace.join("aside")).unwrap();
    symlink(to, &folder).unwrap();
}

/// Every file, link and directory under `dir`, each with its mode, and its
/// bytes or where it leads; of what git keeps, the refs and the checkouts.
fn standing(dir: &Path) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
    let mut found = BTreeMap::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(at) = dirs.pop() {
        for entry in std::fs::read_dir(&at).unwrap() {
            let path = entry.unwrap().path();
            let meta = path.symlink_metadata().unwrap();
            let bytes = if meta.is_symlink() {
                let to = std::fs::read_link(&path).unwrap();
                to.to_string_lossy().into_owned().into_bytes()
            } else if meta.is_dir() && path.ends_with(".git") {
                let refs = common::git_in(&at, &["for-each-ref"]);
                let checkouts = common::git_in(&at, &["worktree", "list"]);
                format!("{refs}\n{checkouts}").into_bytes()
            } else if meta.is_dir() {
                dirs.push(path.clone());
                Vec::new()
            } else {
                std::fs::read(&path).unwrap()
            };
            found.insert(path, (meta.permissions().mode(), bytes));
        }
    }
    found
}

fn doctor_fix(workspace: &Path) -> String {
    let mut args = vec!["doctor", "--fix"];
    if !workspace.join(".rwv-workweave").exists() {
        args.push("--all");
    }
    cli::describe(&cli::run(&args, workspace))
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// The branch of `clone` moved on from another checkout, so that its files are
/// those of the commit before.
fn left_behind_its_branch(clone: &Path, scratch: &Path) {
    let scratch = scratch.join("mover");
    let at = scratch.to_string_lossy();
    common::git_in(clone, &["worktree", "add", "-q", "--detach", &at]);
    std::fs::write(scratch.join("README"), "moved on\n").unwrap();
    common::git_in(&scratch, &["commit", "-qam", "moved on"]);
    let tip = common::git_in(&scratch, &["rev-parse", "HEAD"]);
    common::git_in(clone, &["update-ref", "refs/heads/main", &tip]);
}

type State = (&'static str, fn(&Path, &Path));

/// A state doctor repairs in a folder of members, by its name.
const REPAIRED: [State; 5] = [
    ("a missing member", |folder, _| {
        std::fs::remove_dir_all(folder.join("lib")).unwrap();
    }),
    ("a link in a member's place", |folder, tmp| {
        std::fs::remove_dir_all(folder.join("lib")).unwrap();
        symlink(tmp.join("origins"), folder.join("lib")).unwrap();
    }),
    ("a read-only file of an owned member", |folder, _| {
        set_mode(&folder.join("lib/README"), 0o444);
    }),
    ("a writable file of a reference member", |folder, _| {
        set_mode(&folder.join("docs/README"), 0o644);
    }),
    ("files behind their branch", |folder, tmp| {
        if folder.join("lib/.git").is_dir() {
            left_behind_its_branch(&folder.join("lib"), tmp);
        }
    }),
];

#[test]
fn nothing_behind_a_link_into_another_workspace_is_repaired() {
    for (state, make) in REPAIRED {
        for (from, into) in [("ww", "vv"), ("ww", "another weave"), ("", "another weave")] {
            let case = format!("{state}, {from:?} -> {into}");
            let weave = Weave::new();
            let workspace = match from {
                "" => weave.root.clone(),
                name => weave.seat(name),
            };
            let behind = match into {
                "vv" => weave.seat("vv"),
                _ => a_weave(weave.tmp.path(), "other"),
            }
            .join(FOLDER);
            make(&behind, weave.tmp.path());
            link_its_folder(&workspace, &behind);
            let before = standing(&behind);

            let said = doctor_fix(&workspace);

            let after = standing(&behind);
            let changed: Vec<_> = before
                .keys()
                .chain(after.keys())
                .filter(|path| before.get(*path) != after.get(*path))
                .collect();
            assert!(changed.is_empty(), "{case}: {changed:?}\n{said}");
            let link = workspace.join(FOLDER);
            let named = format!("a link stands at {}", link.display());
            let primary_makes_none = from.is_empty() && !behind.join("lib/.git").exists();
            let nothing_to_do = state == "files behind their branch" && into == "vv";
            if !primary_makes_none && !nothing_to_do {
                assert!(common::says(&said, &named), "{case}:\n{said}");
            }
        }
    }
}

/// Where a link leads to a folder that is no other workspace's: a plain one, one
/// beside a `projects/` that holds no project, and one beside this weave's own
/// `projects/`, moved there with it.
#[test]
fn the_weaves_own_folder_on_another_disk_is_repaired() {
    for beside in ["nothing", "a projects/ of something else", "its projects/"] {
        let weave = Weave::new();
        let disk = weave.tmp.path().join("disk");
        let folder = disk.join("clones");
        std::fs::create_dir_all(&disk).unwrap();
        std::fs::rename(weave.root.join(FOLDER), &folder).unwrap();
        symlink(&folder, weave.root.join(FOLDER)).unwrap();
        match beside {
            "a projects/ of something else" => {
                std::fs::create_dir_all(disk.join("projects/holiday")).unwrap();
            }
            "its projects/" => {
                std::fs::rename(weave.root.join("projects"), disk.join("projects")).unwrap();
                symlink(disk.join("projects"), weave.root.join("projects")).unwrap();
            }
            _ => {}
        }
        let read_only = folder.join("lib/README");
        set_mode(&read_only, 0o444);

        let said = doctor_fix(&weave.root);

        let mode = read_only.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o200, 0o200, "beside {beside}:\n{said}");
    }
}

#[test]
fn a_link_in_a_members_place_below_a_link_stays_wherever_it_leads() {
    let weave = Weave::new();
    let seat = weave.seat("ww");
    let folder = weave.tmp.path().join("disk/clones");
    std::fs::create_dir_all(&folder).unwrap();
    link_its_folder(&seat, &folder);
    symlink(weave.tmp.path(), folder.join("lib")).unwrap();

    let said = doctor_fix(&seat);

    assert!(folder.join("lib").is_symlink(), "{said}");
    assert!(folder.join("docs/.git").is_file(), "{said}");
}

/// rwv makes its trash itself, so a link of that name is a person's.
#[test]
fn a_link_named_as_the_trash_keeps_what_it_leads_to() {
    let weave = Weave::new();
    let theirs = weave.tmp.path().join("theirs");
    std::fs::create_dir_all(theirs.join("holiday")).unwrap();
    std::fs::write(theirs.join("holiday/photo"), "only here\n").unwrap();
    symlink(&theirs, weave.root.join(FOLDER).join(".rwv-trash")).unwrap();

    let said = doctor_fix(&weave.root);

    assert!(theirs.join("holiday/photo").is_file(), "{said}");
}
