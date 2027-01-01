//! `rwv workweave delete`, and the removal that `rwv land --retire` runs, take a whole
//! workweave or none of it, also where they are killed, and lose nothing that somebody
//! saves while they run.

use crate::common;
use crate::common::cli::{describe, run, succeed};
use std::path::{Path, PathBuf};
use std::process::Output;

const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";
const PROJECT: &str = "projects/proj";
const DELETE: [&str; 5] = ["workweave", "delete", "seat", "--project", "proj"];
const MINE: &str = "only here\n";

struct Weave {
    of: common::PushWorkspace,
}

impl Weave {
    fn new() -> Self {
        let of = common::build_workspace("proj", &[(APP, "owned"), (LIB, "owned")]);
        succeed(
            &["workweave", "create", "seat", "--project", "proj"],
            &of.workspace,
        );
        Self { of }
    }

    fn primary(&self) -> &Path {
        &self.of.workspace
    }

    fn outside(&self) -> &Path {
        self.primary().parent().unwrap()
    }

    fn container(&self) -> PathBuf {
        self.outside().join(".workweaves")
    }

    fn seat(&self) -> PathBuf {
        self.container().join("proj--seat")
    }

    fn at(&self, path: &str) -> PathBuf {
        common::under(self.seat(), path)
    }

    fn clone_of(&self, repo: &str) -> PathBuf {
        common::under(self.primary(), repo)
    }

    fn delete(&self, words: &[&str]) -> Output {
        run(&[&DELETE[..], words].concat(), self.primary())
    }

    fn has_all_its_checkouts(&self) -> bool {
        [APP, LIB, PROJECT]
            .iter()
            .all(|repo| self.at(repo).join(".git").exists())
    }

    #[cfg(all(unix, feature = "test-pause"))]
    fn branches(&self) -> usize {
        let branches = [APP, LIB, PROJECT].map(|repo| {
            let list = ["branch", "--list", "proj--seat"];
            common::git_in(self.clone_of(repo), &list).lines().count()
        });
        branches.iter().sum()
    }

    /// What every restore point of `repo` has at `file`.
    #[cfg(all(unix, feature = "test-pause"))]
    fn kept(&self, repo: &str, file: &str) -> Vec<String> {
        let clone = self.clone_of(repo);
        let points = ["for-each-ref", "--format=%(refname)", "refs/rwv/backup"];
        let points = common::git_in(&clone, &points);
        let at = |point: &str| {
            let show = ["show", &format!("{point}:{file}")];
            let shown = common::git()
                .args(show)
                .current_dir(&clone)
                .output()
                .unwrap();
            shown
                .status
                .success()
                .then(|| String::from_utf8(shown.stdout).unwrap())
        };
        points.lines().filter_map(at).collect()
    }
}

/// What `held_before` comes to for each thing that a run of the writer does, until it
/// answers that there is no such one.
#[cfg(all(unix, feature = "test-pause"))]
fn at_each_effect<T: Send>(held_before: impl Fn(usize) -> Option<T> + Sync) -> Vec<T> {
    const AT_ONCE: usize = 4;
    let held_before = &held_before;
    std::thread::scope(|scope| {
        let each = |first: usize| {
            move || -> Vec<T> {
                let all = (first..).step_by(AT_ONCE);
                all.map_while(held_before).collect()
            }
        };
        let runs = (1..=AT_ONCE).map(|first| scope.spawn(each(first)));
        let runs: Vec<_> = runs.collect();
        runs.into_iter()
            .flat_map(|run| run.join().unwrap())
            .collect()
    })
}

#[cfg(all(unix, feature = "test-pause"))]
fn held(args: &[&str], at: &Path, (weave, nth): (&Weave, usize)) -> Option<common::pause::Paused> {
    let mut cmd = common::rwv_std();
    cmd.args(args).current_dir(at);
    let pause = weave.outside().join("pause");
    common::pause::Paused::spawn(cmd, &format!("effect-{nth}"), &pause).ok()
}

/// Killed before each thing that it does, the next command ends it: all of the
/// workweave stands, or nothing does, and one made out of it is led on in both places
/// that say so.
#[cfg(all(unix, feature = "test-pause"))]
#[test]
fn a_delete_killed_before_any_of_its_effects_is_ended_by_the_next_command() {
    let went = at_each_effect(|nth| {
        let weave = Weave::new();
        succeed(
            &["workweave", "create", "kid", "--target", "main"],
            &weave.seat(),
        );
        std::fs::write(weave.at(LIB).join("README.md"), MINE).unwrap();
        let args = [&DELETE[..], &["--discard-uncommitted"]].concat();
        held(&args, weave.primary(), (&weave, nth))?.kill();

        let told = describe(&succeed(&["lock"], weave.primary()));

        let said = format!("{nth}: {told}");
        let is_gone = !weave.seat().exists();
        if !is_gone {
            assert!(weave.has_all_its_checkouts(), "{said}");
            let edited = std::fs::read_to_string(weave.at(LIB).join("README.md"));
            assert_eq!(edited.unwrap(), MINE, "{said}");
            assert_eq!(weave.branches(), 3, "{said}");
        }
        let kid = weave.container().join("proj--kid");
        let marker = std::fs::read_to_string(kid.join(".rwv-workweave")).unwrap();
        let index = weave.clone_of(PROJECT).join(".git/rwv-workweave-index");
        let index = std::fs::read_to_string(index).unwrap();
        for says in [&marker, &index] {
            assert_eq!(says.contains("proj--seat"), !is_gone, "{said}\n{says}");
        }

        if !is_gone {
            let again = weave.delete(&["--discard-uncommitted"]);
            assert_eq!(again.status.code(), Some(0), "{nth}: {}", describe(&again));
        }
        assert_eq!(weave.branches(), 0, "{said}");
        assert!(
            weave.kept(LIB, "README.md").contains(&MINE.to_owned()),
            "{said}"
        );
        let left = std::fs::read_dir(weave.container()).unwrap();
        let left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(left, ["proj--kid"], "{said}");
        let worktrees = common::git_in(weave.clone_of(LIB), &["worktree", "list"]);
        assert!(!worktrees.contains("proj--seat"), "{said}\n{worktrees}");
        Some(is_gone)
    });
    let gone = went.iter().filter(|went| **went).count();
    assert!(gone > 0 && gone < went.len(), "{went:?}");
}

/// Killed in the removal, the landing stays done, and the workweave is whole or gone.
#[cfg(all(unix, feature = "test-pause"))]
#[test]
fn a_retire_killed_in_its_removal_leaves_the_landing_done() {
    let landed = at_each_effect(|nth| {
        let weave = Weave::new();
        std::fs::write(weave.at(APP).join("work.txt"), MINE).unwrap();
        common::git_in(weave.at(APP), &["add", "work.txt"]);
        common::git_in(weave.at(APP), &["commit", "-qm", "work"]);
        let killed = held(&["land", "--retire"], &weave.seat(), (&weave, nth))?.kill();
        let has_landed = || weave.clone_of(APP).join("work.txt").exists();
        if !has_landed() {
            return Some(None);
        }

        let first = run(&["status"], weave.primary());
        // Without it the folder is empty, and nobody can tell what it was.
        let stood = weave.seat().join(".rwv-workweave").exists();
        let goes_on = match stood {
            true => run(&["land", "--continue"], &weave.seat()),
            false => run(&["lock"], weave.primary()),
        };

        let said = [&killed, &first, &goes_on].map(describe).join("\n");
        let was_all_done = || stood && said.contains("nothing of it is left to do");
        assert!(goes_on.status.success() || was_all_done(), "{nth}: {said}");
        assert!(!weave.seat().exists() && has_landed(), "{nth}: {said}");
        assert_eq!(weave.branches(), 0, "{nth}: {said}");
        succeed(&["lock"], weave.primary());
        Some(Some(()))
    });
    assert!(landed.iter().flatten().count() > 0, "{landed:?}");
}

/// What is saved in a checkout has the delete stop, until that is gone and nobody can
/// save there. What comes beside them keeps the folder, and is named.
#[cfg(all(unix, feature = "test-pause"))]
#[test]
fn what_somebody_saves_while_a_delete_runs_is_never_lost() {
    let args = [&DELETE[..], &["--json"]].concat();
    for (file, ends_with) in [
        (format!("{LIB}/README.md"), 1),
        (format!("{LIB}/since.txt"), 1),
        ("since.txt".to_owned(), 3),
    ] {
        let ends = at_each_effect(|nth| {
            let weave = Weave::new();
            let held = held(&args, weave.primary(), (&weave, nth))?;
            let at = weave.at(&file);
            let is_saved = std::fs::write(&at, MINE).is_ok();
            let out = held.release();

            let said = format!("{file}, {nth}: {}", describe(&out));
            let exit = out.status.code().unwrap();
            if !is_saved {
                assert_eq!(exit, 0, "{said}");
                return Some(exit);
            }
            assert_eq!(
                std::fs::read_to_string(&at).ok().as_deref(),
                Some(MINE),
                "{said}"
            );
            match exit {
                1 => assert!(weave.has_all_its_checkouts(), "{said}"),
                3 => {
                    let told: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
                    let left = told["left"].to_string();
                    let folder = if ends_with == 1 { LIB } else { "since.txt" };
                    assert!(left.contains(folder), "{said}");
                    assert!(left.contains("is no workweave any more"), "{said}");
                    assert!(!weave.at(APP).exists(), "{said}");
                }
                other => panic!("{other}: {said}"),
            }
            Some(exit)
        });
        assert!(ends.contains(&ends_with), "{file}: {ends:?}");
    }
}

/// A landing that retires stops over what is saved in a checkout, and is then taken back
/// from either end; once the checkouts are gone it is done, and what is saved in the place
/// of one stays there.
#[cfg(all(unix, feature = "test-pause"))]
#[test]
fn what_somebody_saves_while_a_retire_runs_stops_it_or_stays_where_the_checkout_was() {
    let file = format!("{LIB}/README.md");
    let ends = at_each_effect(|nth| {
        let weave = Weave::new();
        std::fs::write(weave.at(APP).join("work.txt"), MINE).unwrap();
        common::git_in(weave.at(APP), &["add", "work.txt"]);
        common::git_in(weave.at(APP), &["commit", "-qm", "work"]);
        let held = held(&["land", "--retire"], &weave.seat(), (&weave, 3 * nth - 2))?;
        std::fs::create_dir_all(weave.at(LIB)).unwrap();
        std::fs::write(weave.at(&file), MINE).unwrap();
        let out = held.release();

        let said = format!("{}: {}", 3 * nth - 2, describe(&out));
        let is_saved = || std::fs::read_to_string(weave.at(&file)).is_ok_and(|text| text == MINE);
        let has_landed = || weave.clone_of(APP).join("work.txt").exists();
        assert!(is_saved() && has_landed(), "{said}");
        let exit = out.status.code().unwrap();
        match exit {
            1 => {
                assert!(said.contains("the workweave was not deleted"), "{said}");
                assert!(said.contains("rwv land --continue"), "{said}");
                assert!(said.contains(LIB), "{said}");
                assert!(weave.has_all_its_checkouts(), "{said}");
                let from = match nth % 2 {
                    0 => weave.primary().to_path_buf(),
                    _ => weave.seat(),
                };
                let aborted = succeed(&["abort"], &from);
                assert!(
                    !has_landed() && is_saved(),
                    "{said}\n{}",
                    describe(&aborted)
                );
            }
            3 => {
                assert!(said.contains("is no workweave any more"), "{said}");
                assert!(!weave.at(APP).exists(), "{said}");
                let aborted = run(&["abort"], weave.primary());
                assert!(!aborted.status.success(), "{}", describe(&aborted));
                assert!(has_landed() && is_saved(), "{said}");
            }
            other => panic!("{other}: {said}"),
        }
        Some(exit)
    });
    assert!(ends.contains(&1) && ends.contains(&3), "{ends:?}");
}

/// Every name below `root` with its mode and what it holds.
#[cfg(unix)]
fn all_in(root: &Path) -> Vec<(PathBuf, u32, Vec<u8>)> {
    use std::os::unix::fs::PermissionsExt;
    let mut all = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let at = entry.unwrap().path();
            let meta = at.symlink_metadata().unwrap();
            let holds = match meta.file_type() {
                kind if kind.is_dir() => Vec::new(),
                kind if kind.is_symlink() => {
                    let to = std::fs::read_link(&at).unwrap();
                    to.into_os_string().into_encoded_bytes()
                }
                _ => std::fs::read(&at).unwrap(),
            };
            if meta.is_dir() {
                folders.push(at.clone());
            }
            all.push((at, meta.permissions().mode(), holds));
        }
    }
    all.sort();
    all
}

#[cfg(unix)]
#[test]
fn a_refused_delete_leaves_every_file_and_mode_as_it_was() {
    use std::os::unix::fs::PermissionsExt;
    let weave = Weave::new();
    let exclude = weave.clone_of(APP).join(".git/info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(exclude, "cache/\n").unwrap();
    let cache = weave.at(APP).join("cache");
    std::fs::create_dir(&cache).unwrap();
    std::fs::write(cache.join("module"), "pinned").unwrap();
    std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o555)).unwrap();
    std::fs::write(weave.at(LIB).join("README.md"), MINE).unwrap();
    std::fs::write(weave.at("notes"), MINE).unwrap();
    let before = all_in(&weave.seat());

    let out = weave.delete(&[]);

    assert_eq!(out.status.code(), Some(1), "{}", describe(&out));
    assert_eq!(all_in(&weave.seat()), before);
    let words = ["--discard-uncommitted", "--discard-unrecognized"];
    let out = weave.delete(&words);
    assert_eq!(out.status.code(), Some(0), "{}", describe(&out));
    assert!(!weave.seat().exists());
}

#[cfg(unix)]
#[test]
fn a_folder_its_owner_cannot_list_stops_a_delete_until_the_line_told_is_run() {
    use std::os::unix::fs::PermissionsExt;
    let weave = Weave::new();
    let shut = weave.at("shut");
    std::fs::create_dir(&shut).unwrap();
    std::fs::write(shut.join("notes"), MINE).unwrap();
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).unwrap();

    let every_word = ["--discard-uncommitted", "--discard-unrecognized"];
    let said = describe(&weave.delete(&every_word));

    let opens = common::advised_command(&said, "chmod ");
    assert!(opens.starts_with("chmod u+rwx "), "{said}");
    assert!(weave.has_all_its_checkouts(), "{said}");
    let status = common::cleared_env::command("sh")
        .args(["-c", &opens])
        .status();
    assert!(status.unwrap().success(), "{opens}");
    assert_eq!(std::fs::read_to_string(shut.join("notes")).unwrap(), MINE);
    let line = common::advised_command(&said, "rwv workweave delete");
    let out = common::run_advised(&line, weave.primary());
    assert!(out.status.success(), "{line}: {}", describe(&out));
}

/// With less room than the file is long.
#[cfg(target_os = "linux")]
#[test]
fn a_big_file_a_pipe_and_a_socket_at_the_root_go_unread() {
    use std::os::fd::AsRawFd;
    let weave = Weave::new();
    let dump = std::fs::File::create(weave.at("dump")).unwrap();
    dump.set_len(64 << 30).unwrap();
    let pipe = common::cleared_env::command("mkfifo")
        .arg(weave.at("pipe"))
        .status();
    assert!(pipe.unwrap().success());
    // The name of a socket may have some hundred bytes, and a folder here has more.
    let seat = std::fs::File::open(weave.seat()).unwrap();
    let socket = format!("/proc/self/fd/{}/sock", seat.as_raw_fd());
    let _socket = std::os::unix::net::UnixListener::bind(socket).unwrap();
    let rwv = common::rwv_std();
    let mut limited = common::cleared_env::command("sh");
    limited
        .args(["-c", "ulimit -v 16000000; exec \"$@\"", "sh"])
        .arg(rwv.get_program())
        .args(DELETE)
        .arg("--discard-unrecognized")
        .current_dir(weave.primary());
    let set = rwv
        .get_envs()
        .filter_map(|(name, value)| Some((name, value?)));
    limited.envs(set);

    let out = limited.output().unwrap();

    assert_eq!(out.status.code(), Some(0), "{}", describe(&out));
    assert!(!weave.seat().exists());
}

/// A clone, a checkout of another clone, or a link where a member's checkout stood: no
/// word takes it, and one refusal says what to move and what to type then.
#[test]
fn what_is_not_the_weaves_in_a_members_place_stays_and_one_refusal_leads_through() {
    type Put = fn(&Weave, &Path);
    let puts: [(&str, Put); 3] = [
        ("a clone of its own", |weave, at| {
            let from = common::file_url(weave.clone_of(LIB));
            let to = at.to_str().unwrap();
            common::git_in(weave.outside(), &["clone", "-q", &from, to]);
        }),
        ("a checkout of another clone", |weave, at| {
            let from = common::file_url(weave.clone_of(LIB));
            let other = weave.outside().join("other");
            let to = other.to_str().unwrap();
            common::git_in(weave.outside(), &["clone", "-q", &from, to]);
            let add = ["worktree", "add", "-q", "--detach", at.to_str().unwrap()];
            common::git_in(&other, &add);
        }),
        ("a link to ", |weave, at| {
            let to = weave.outside().join("elsewhere");
            std::fs::create_dir(&to).unwrap();
            let kind = repoweave::symlink::LinkTarget::Directory;
            repoweave::symlink::create(&to, at, kind).unwrap();
        }),
    ];
    let every_word = [
        "--discard-uncommitted",
        "--discard-unlanded",
        "--discard-unpublished",
        "--discard-unrecognized",
    ];
    for (what, put) in puts {
        let weave = Weave::new();
        let at = weave.at(LIB);
        std::fs::remove_dir_all(&at).unwrap();
        put(&weave, &at);
        std::fs::write(at.join("mine.txt"), MINE).unwrap();
        for words in [&[][..], &every_word] {
            let out = weave.delete(words);
            let said = describe(&out);
            assert_eq!(out.status.code(), Some(1), "{said}");
            assert!(said.contains(what), "{said}");
            assert!(weave.at(APP).exists(), "{said}");
        }
        let said = describe(&weave.delete(&[]));
        let moves = said.split("Move ").nth(1);
        let moves = moves.and_then(|moves| moves.split(" out of the workweave").next());
        let moves = PathBuf::from(moves.unwrap_or_else(|| panic!("{said}")));
        let moved = weave.outside().join("moved");
        std::fs::rename(&moves, &moved).unwrap();

        let line = common::advised_command(&said, "rwv workweave delete");
        let out = common::run_advised(&line, weave.primary());

        assert_eq!(out.status.code(), Some(0), "{line}: {}", describe(&out));
        assert!(!weave.seat().exists(), "{line}");
        let mine = std::fs::read_to_string(moved.join("mine.txt"));
        assert_eq!(mine.unwrap(), MINE, "{what}");
    }
}

#[test]
fn what_git_was_told_for_one_checkout_alone_is_named_as_gone() {
    let weave = Weave::new();
    let app = weave.at(APP);
    common::git_in(&app, &["config", "extensions.worktreeConfig", "true"]);
    common::git_in(&app, &["config", "--worktree", "my.key", "here"]);

    let out = weave.delete(&[]);

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(0), "{said}");
    assert!(
        said.contains(&format!("{APP}: what git was told for this checkout alone")),
        "{said}"
    );
    assert!(said.contains("my.key"), "{said}");
}

/// The commit still has it, so it counts as an edit, and its text may be a secret.
#[test]
fn an_ignored_file_goes_into_no_store_though_the_commit_still_has_it() {
    let weave = Weave::new();
    let app = weave.at(APP);
    std::fs::write(app.join(".env"), "old\n").unwrap();
    common::git_in(&app, &["add", ".env"]);
    common::commit_staged(&app, "by mistake");
    common::git_in(&app, &["rm", "-q", "--cached", ".env"]);
    std::fs::write(app.join(".gitignore"), ".env\n").unwrap();
    std::fs::write(app.join(".env"), MINE).unwrap();
    let every_word = ["--discard-uncommitted", "--discard-unlanded"];

    let said = describe(&weave.delete(&every_word));

    assert!(said.contains("git is told to ignore .env"), "{said}");
    assert!(weave.has_all_its_checkouts(), "{said}");
    assert_eq!(std::fs::read_to_string(app.join(".env")).unwrap(), MINE);
    let all = ["cat-file", "--batch-all-objects", "--batch"];
    let all = common::git().args(all).current_dir(&app).output().unwrap();
    assert!(!String::from_utf8_lossy(&all.stdout).contains(MINE));

    common::git_in(&app, &["add", ".gitignore"]);
    common::commit_staged(&app, "not tracked any more");
    let out = weave.delete(&every_word);

    assert_eq!(out.status.code(), Some(0), "{}", describe(&out));
    assert!(!weave.seat().exists());
}
