//! Every verb that writes or removes, run in a workspace part of which is a
//! link: what stands behind the link and is not that workspace's own is as it
//! was before, by name, content and mode, its stores' refs, settings and
//! checkouts among them. A cell that may write there is in [`MAY_WRITE`], which
//! says why; no cell takes away what only a person has there.
//!
//! A link from a primary into one of its own workweaves is not in the table:
//! the checkouts there belong to the clones the link would stand in place of.

use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use repoweave::cli::during_op::{decided, DuringAnOperation};

use crate::common::standing::{changed, standing, Standing};
use crate::common::{self, cli};

const LIB: &str = "local/origins/lib";
const TOOL: &str = "local/origins/tool";

/// Each verb with a command of it that has something to do in [`Scene::new`].
const VERBS: &[&[&str]] = &[
    &["activate", "p"],
    &["adopt", "@/c/ws/projects/r"],
    &["branch", "create", "topic"],
    &["branch", "delete", "spare"],
    &["branch", "rename", "renamed"],
    &["branch", "set-history", "merge"],
    &["branch", "set-mode", "declared"],
    &["cherry-pick", "picked"],
    &["doctor", "--fix"],
    &["doctor", "--fix", "--all"],
    &["fetch"],
    &["init", "q", "--history", "linear"],
    &["integration", "set", "static-files", "files", "[]"],
    &["integration", "set-enabled", "gita", "true"],
    &["integration", "swap", "npm-workspaces", "pnpm-workspaces"],
    &["land"],
    &["land", "--retire"],
    &["leave", "--all"],
    &["leave", LIB],
    &["lock", "--commit"],
    &["materialize"],
    &[
        "member",
        "add",
        "file://@/origins/new.git",
        "--role",
        "owned",
    ],
    &["member", "move", TOOL, "--to", "q"],
    &["member", "pin", LIB, "earlier"],
    &["member", "place", LIB],
    &["member", "remove", LIB],
    &["member", "remove", LIB, "--delete"],
    &[
        "member",
        "remove",
        LIB,
        "--delete",
        "--delete-shared-clone",
        "--discard-unpublished",
    ],
    &["member", "set-branch", LIB, "next"],
    &["member", "set-recurse-submodules", LIB, "true"],
    &["member", "set-role", LIB, "reference"],
    &["member", "set-url", LIB, "file://@/origins/new.git"],
    &["member", "split-branch", LIB],
    &["pull"],
    &["push"],
    &["restore-point", "drop", LIB, "--all"],
    &["restore-point", "prune"],
    &["switch", "spare"],
    &["sync"],
    &["undo"],
    &["update"],
    &["update", "--remote"],
    &["workweave", "create", "new"],
    &["workweave", "delete", "ww"],
    &[
        "workweave",
        "delete",
        "ww",
        "--discard-uncommitted",
        "--discard-unlanded",
        "--discard-unpublished",
        "--discard-unrecognized",
    ],
    &["workweave", "set-copy", "notes"],
    &["workweave", "set-default-create-basedir", "elsewhere"],
    &["workweave", "set-disposable", "notes"],
    &["workweave", "set-link", "notes"],
];

/// The verbs with no cell, each for what a cell would need first.
const NO_CELL: &[(&str, &str)] = &[
    ("clone", "an empty directory, which holds no link"),
    ("restore-point restore", "a restore point of the member"),
    ("workweave", "a program that starts it as its hook"),
];

const MEMBER: [&str; 3] = [LIB, "local/origins", "local"];
const PROJECT: [&str; 2] = ["projects", "projects/p"];
const SEAT: [&str; 1] = ["the workweave"];

struct MayWrite {
    at: &'static [&'static str],
    /// How the commands begin.
    verbs: &'static [&'static str],
    /// What the paths written hold.
    under: &'static [&'static str],
    why: &'static str,
}

const MAY_WRITE: &[MayWrite] = &[
    MayWrite {
        at: &MEMBER,
        verbs: &[
            "adopt",
            "branch create",
            "branch set-mode",
            "fetch",
            "member add",
            "member pin",
            "member set-branch",
            "member set-role",
            "pull",
            "restore-point prune",
            "switch",
            "update",
            "workweave create",
        ],
        under: &["local/origins/", "/worktrees/"],
        why: "the member is the one behind the link, and the verb works on the member",
    },
    MayWrite {
        at: &MEMBER,
        verbs: &["leave"],
        under: &["local/origins/"],
        why: "it leaves the repository, which has one jj for all who use it",
    },
    MayWrite {
        at: &MEMBER,
        verbs: &["workweave delete", "doctor --fix --all"],
        under: &[
            "/.git/rwv-linked",
            "/.jj/repo/",
            "/.git/objects",
            "/.git/refs/jj",
        ],
        why: "the store notes what it was asked, and nothing of a checkout changes",
    },
    MayWrite {
        at: &[LIB],
        verbs: &["member remove"],
        under: &[
            "/.git/FETCH_HEAD",
            "/.git/objects",
            "refs/remotes/",
            "/.jj/repo/",
        ],
        why: "it asks the remotes what they have, and then takes away the link alone",
    },
    MayWrite {
        at: &PROJECT,
        verbs: &[
            "adopt",
            "branch",
            "doctor --fix",
            "fetch",
            "init",
            "integration",
            "leave",
            "member",
            "pull",
            "restore-point prune",
            "switch",
            "update --remote",
            "workweave create",
            "workweave set",
        ],
        under: &["projects/", "/worktrees/"],
        why: "the project is the one behind the link, and the verb writes the project",
    },
    MayWrite {
        at: &SEAT,
        verbs: &[
            "activate",
            "adopt",
            "branch",
            "cherry-pick",
            "doctor",
            "fetch",
            "init",
            "integration",
            "land",
            "leave",
            "lock",
            "materialize",
            "member",
            "pull",
            "push",
            "restore-point",
            "switch",
            "sync",
            "undo",
            "update",
            "workweave create",
            "workweave set",
        ],
        under: &["/"],
        why: "a verb typed there acts in the workweave the link leads to; one that deletes refuses",
    },
];

fn deletes(verb: &str) -> bool {
    ["--retire", "--delete", "workweave delete"]
        .iter()
        .any(|word| verb.contains(word))
}

fn may_write(at: &str, verb: &str, path: &str) -> bool {
    let refused = SEAT.contains(&at) && deletes(verb);
    !refused
        && MAY_WRITE
            .iter()
            .filter(|row| row.at.contains(&at))
            .filter(|row| row.verbs.iter().any(|begin| verb.starts_with(begin)))
            .any(|row| row.under.iter().any(|part| path.contains(part)))
}

struct Scene {
    tmp: tempfile::TempDir,
    seat: PathBuf,
    behind: Vec<PathBuf>,
    /// The member's clone or checkout behind the link, where there is one.
    lib: Option<PathBuf>,
}

fn commit(repo: &Path, file: &str, text: &str) {
    std::fs::write(repo.join(file), text).unwrap();
    common::git_in(repo, &["add", file]);
    common::git_in(repo, &["commit", "-qm", file]);
}

fn weave(stage: &Path, name: &str) -> PathBuf {
    let root = stage.join(name).join("ws");
    std::fs::create_dir_all(root.join("projects")).unwrap();
    cli::succeed(&["init", "p", "--history", "linear"], &root);
    for (member, role) in [("lib", "owned"), ("tool", "owned"), ("docs", "reference")] {
        let url = common::file_url(stage.join(format!("origins/{member}.git")));
        cli::succeed(&["member", "add", &url, "--role", role], &root);
    }
    let project = root.join("projects/p");
    cli::succeed(&["lock", "--commit"], &root);
    let remote = stage.join(format!("origins/{name}-p.git"));
    common::git_in(
        stage,
        &[
            "clone",
            "-q",
            "--bare",
            &project.to_string_lossy(),
            &remote.to_string_lossy(),
        ],
    );
    common::git_in(
        &project,
        &["remote", "add", "origin", &remote.to_string_lossy()],
    );
    common::git_in(&project, &["fetch", "-q", "origin"]);
    common::git_in(
        &project,
        &["branch", "-q", "--set-upstream-to=origin/main", "main"],
    );
    cli::succeed(
        &["init", "q", "--history", "linear", "--no-activate"],
        &root,
    );
    root
}

/// What only a person has in the clone or checkout at `lib`.
fn a_persons_work(lib: &Path) {
    let exclude = common::git_in(lib, &["rev-parse", "--git-path", "info/exclude"]);
    std::fs::write(lib.join(exclude.trim()), "*.env\n").unwrap();
    std::fs::write(lib.join("local.env"), "only here\n").unwrap();
    std::fs::write(lib.join("README"), "stashed\n").unwrap();
    common::git_in(lib, &["stash", "-q"]);
    let side = common::git_in(lib, &["commit-tree", "-m", "only here", "HEAD^{tree}"]);
    common::git_in(lib, &["branch", "side", side.trim()]);
    std::fs::set_permissions(lib.join("README"), std::fs::Permissions::from_mode(0o444)).unwrap();
}

fn a_persons_work_stands(lib: &Path) -> bool {
    std::fs::read(lib.join("local.env")).is_ok_and(|text| text == b"only here\n")
        && !common::git_in(lib, &["stash", "list"]).is_empty()
        && !common::git_in(lib, &["branch", "--list", "side"]).is_empty()
}

impl Scene {
    fn new(from: &str, at: &str, into: &str) -> Self {
        let tmp = common::tempdir().unwrap();
        let stage = repoweave::path_spelling::resolve(tmp.path())
            .unwrap()
            .join("stage");
        std::fs::create_dir_all(stage.join("origins")).unwrap();
        for name in ["lib", "tool", "docs", "new"] {
            let bare = stage.join(format!("origins/{name}.git"));
            common::init_bare_repo_with_commit(&bare);
            let clone = stage.join("pusher").join(name);
            common::git_in(
                &stage,
                &[
                    "clone",
                    "-q",
                    &bare.to_string_lossy(),
                    &clone.to_string_lossy(),
                ],
            );
            common::git_in(&clone, &["tag", "earlier"]);
            commit(&clone, "second.txt", "second\n");
            common::git_in(&clone, &["branch", "next"]);
            common::git_in(&clone, &["push", "-q", "origin", "main", "next", "earlier"]);
        }
        let ours = weave(&stage, "a");
        let theirs = weave(&stage, "b");
        // A checkout linked to a clone keeps the clone by itself.
        let of_theirs = match from {
            "the primary" => &[][..],
            _ => &["bw"],
        };
        for (root, names) in [(&ours, &["ww", "vv"][..]), (&theirs, of_theirs)] {
            for name in names {
                cli::succeed(&["workweave", "create", "--project", "p", name], root);
            }
        }
        let third = stage.join("c/ws");
        std::fs::create_dir_all(third.join("projects")).unwrap();
        cli::succeed(&["init", "r", "--history", "linear"], &third);
        cli::succeed(
            &[
                "member",
                "add",
                &common::file_url(stage.join("origins/new.git")),
                "--role",
                "owned",
            ],
            &third,
        );
        cli::succeed(&["lock", "--commit"], &third);

        let seats = |name: &str| stage.join("a/.workweaves").join(name);
        let (ww, vv) = (seats("p--ww"), seats("p--vv"));
        commit(&ww.join(TOOL), "feature.txt", "of ww\n");
        cli::succeed(&["lock", "--commit"], &ww);
        let project = ours.join("projects/p");
        common::git_in(&project, &["branch", "picked"]);
        common::git_in(&project, &["branch", "spare"]);
        cli::succeed(&["branch", "set-mode", "spare", "declared"], &ours);
        for name in ["lib", "docs"] {
            let clone = stage.join("pusher").join(name);
            commit(&clone, "newer.txt", "newer\n");
            common::git_in(&clone, &["push", "-q", "origin", "main"]);
        }
        let theirs_beside = stage.join("disk/theirs");
        std::fs::create_dir_all(&theirs_beside).unwrap();
        common::git_in(&theirs_beside, &["init", "-q"]);
        commit(&theirs_beside, "photo", "only here\n");

        let seat = match from {
            "the primary" => ours.clone(),
            _ => ww.clone(),
        };
        let link = match at {
            "the workweave" => seat.clone(),
            at => seat.join(at),
        };
        let relative = link.strip_prefix(&seat).unwrap().to_path_buf();
        let (to, behind) = match into {
            "its own disk" => (stage.join("disk").join("own"), vec![theirs_beside.clone()]),
            "another weave" if at == "the workweave" => {
                (stage.join("b/.workweaves/p--bw"), vec![stage.join("b")])
            }
            "another weave" => (theirs.join(&relative), vec![stage.join("b")]),
            _ => (vv.join(&relative), vec![vv.clone()]),
        };
        let to = match relative.as_os_str().is_empty() {
            true if into == "another workweave" => vv.clone(),
            _ => to,
        };
        let away = match into {
            "its own disk" => to.clone(),
            _ => stage.join("aside"),
        };
        std::fs::rename(&link, &away).unwrap();
        symlink(&to, &link).unwrap();
        let lib = match at {
            at if PROJECT.contains(&at) => None,
            _ => repoweave::path_spelling::resolve(&seat.join(LIB)).ok(),
        };
        if let Some(lib) = &lib {
            a_persons_work(lib);
        }
        let mut behind = behind;
        if into == "another workweave" {
            for checkout in [LIB, TOOL, "projects/p"] {
                let private = ["rev-parse", "--absolute-git-dir"];
                let private = common::git_in(vv.join(checkout), &private);
                behind.push(PathBuf::from(private.trim()));
            }
        }
        let scene = Self {
            tmp,
            seat,
            behind,
            lib,
        };
        copy(&scene.stage(), &scene.pristine());
        scene
    }

    fn stage(&self) -> PathBuf {
        repoweave::path_spelling::resolve(self.tmp.path())
            .unwrap()
            .join("stage")
    }

    fn pristine(&self) -> PathBuf {
        self.tmp.path().join("pristine")
    }

    fn standing(&self) -> Standing {
        self.behind.iter().flat_map(|dir| standing(dir)).collect()
    }

    fn put_back(&self) {
        std::fs::remove_dir_all(self.stage()).unwrap();
        copy(&self.pristine(), &self.stage());
    }
}

fn copy(from: &Path, to: &Path) {
    let done = common::cleared_env::command("cp")
        .arg("-a")
        .args([from, to])
        .status();
    assert!(done.unwrap().success());
}

/// Run each verb in the scene as it was made, and require what [`MAY_WRITE`]
/// and [`a_persons_work_stands`] say of it.
fn holds(from: &str, at: &str, into: &str) {
    let scene = Scene::new(from, at, into);
    let stage = scene.stage();
    let place = stage.to_string_lossy().into_owned();
    let seat = scene.seat.to_string_lossy().into_owned();
    let before = scene.standing();
    assert!(!before.is_empty());
    let mut wrong = Vec::new();
    for verb in VERBS {
        let words: Vec<String> = verb.iter().map(|word| word.replace('@', &place)).collect();
        let mut args = vec!["-C", &seat];
        args.extend(words.iter().map(String::as_str));
        let verb = verb.join(" ");

        let out = cli::run(&args, scene.tmp.path());

        let after = scene.standing();
        let written: Vec<String> = changed(&before, &after)
            .into_iter()
            .map(|path| path.strip_prefix(&stage).unwrap().display().to_string())
            .filter(|path| !may_write(at, &verb, path))
            .collect();
        let asked = into == "its own disk" && deletes(&verb);
        let gone = scene
            .lib
            .as_deref()
            .is_some_and(|lib| !asked && !a_persons_work_stands(lib));
        if gone || !written.is_empty() {
            let lost = if gone {
                "a person's work is gone, "
            } else {
                ""
            };
            let said = cli::describe(&out);
            wrong.push(format!("`rwv {verb}`: {lost}written: {written:#?}\n{said}"));
        }
        scene.put_back();
    }
    assert!(
        wrong.is_empty(),
        "{from}, {at} -> {into}:\n{}",
        wrong.join("\n\n")
    );
}

#[test]
fn every_verb_that_writes_has_a_cell() {
    let refused = decided().filter(|(_, decision)| *decision == DuringAnOperation::Refused);
    let missing: Vec<&str> = refused
        .map(|(verb, _)| verb)
        .filter(|verb| !NO_CELL.iter().any(|(without, _)| without == verb))
        .filter(|verb| !VERBS.iter().any(|words| words.join(" ").starts_with(verb)))
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
    for row in MAY_WRITE {
        for begin in row.verbs {
            let named = VERBS.iter().any(|words| words.join(" ").starts_with(begin));
            assert!(named, "{begin}, which {}, is no verb here", row.why);
        }
    }
}

macro_rules! scenes {
    ($($name:ident: $from:literal, $at:expr, $into:literal;)*) => {
        $(#[test] fn $name() { holds($from, $at, $into); })*
    };
}

scenes! {
    a_member_of_a_primary_on_its_own_disk: "the primary", LIB, "its own disk";
    a_member_of_a_primary_in_another_weave: "the primary", LIB, "another weave";
    an_owner_of_a_primary_on_its_own_disk: "the primary", "local/origins", "its own disk";
    an_owner_of_a_primary_in_another_weave: "the primary", "local/origins", "another weave";
    a_host_of_a_primary_on_its_own_disk: "the primary", "local", "its own disk";
    a_host_of_a_primary_in_another_weave: "the primary", "local", "another weave";
    the_projects_of_a_primary_on_its_own_disk: "the primary", "projects", "its own disk";
    the_projects_of_a_primary_in_another_weave: "the primary", "projects", "another weave";
    a_project_of_a_primary_on_its_own_disk: "the primary", "projects/p", "its own disk";
    a_project_of_a_primary_in_another_weave: "the primary", "projects/p", "another weave";
    a_member_of_a_workweave_on_its_own_disk: "a workweave", LIB, "its own disk";
    a_member_of_a_workweave_in_another_weave: "a workweave", LIB, "another weave";
    a_member_of_a_workweave_in_another_workweave: "a workweave", LIB, "another workweave";
    an_owner_of_a_workweave_on_its_own_disk: "a workweave", "local/origins", "its own disk";
    an_owner_of_a_workweave_in_another_weave: "a workweave", "local/origins", "another weave";
    an_owner_of_a_workweave_in_another_workweave: "a workweave", "local/origins", "another workweave";
    a_host_of_a_workweave_on_its_own_disk: "a workweave", "local", "its own disk";
    a_host_of_a_workweave_in_another_weave: "a workweave", "local", "another weave";
    a_host_of_a_workweave_in_another_workweave: "a workweave", "local", "another workweave";
    the_projects_of_a_workweave_on_its_own_disk: "a workweave", "projects", "its own disk";
    the_projects_of_a_workweave_in_another_weave: "a workweave", "projects", "another weave";
    the_projects_of_a_workweave_in_another_workweave: "a workweave", "projects", "another workweave";
    a_project_of_a_workweave_on_its_own_disk: "a workweave", "projects/p", "its own disk";
    a_project_of_a_workweave_in_another_weave: "a workweave", "projects/p", "another weave";
    a_project_of_a_workweave_in_another_workweave: "a workweave", "projects/p", "another workweave";
    its_place_of_a_workweave_on_its_own_disk: "a workweave", "the workweave", "its own disk";
    its_place_of_a_workweave_in_another_weave: "a workweave", "the workweave", "another weave";
    its_place_of_a_workweave_in_another_workweave: "a workweave", "the workweave", "another workweave";
}
