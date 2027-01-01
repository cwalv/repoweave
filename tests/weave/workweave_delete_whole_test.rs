//! `rwv workweave delete`, and the removal that `rwv land --retire` runs, take a whole
//! workweave or none of it, also where they are killed, and lose nothing that somebody
//! saves while they run.

use crate::common;
use crate::common::cli::{describe, run, succeed};
#[cfg(all(unix, feature = "test-pause"))]
use crate::common::put_back::AsItStood;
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

/// A weave that is made once and serves many rounds.
#[cfg(all(unix, feature = "test-pause"))]
struct PutBack {
    weave: Weave,
    made: AsItStood,
}

#[cfg(all(unix, feature = "test-pause"))]
impl PutBack {
    fn new(weave: Weave) -> Self {
        let made = AsItStood::of(weave.outside());
        Self { weave, made }
    }

    fn as_made(&self) -> &Weave {
        self.made.put_back();
        &self.weave
    }
}

#[cfg(all(unix, feature = "test-pause"))]
struct Rounds(Vec<PutBack>);

#[cfg(all(unix, feature = "test-pause"))]
impl Rounds {
    fn in_weaves(made: impl Fn() -> Weave + Sync) -> Self {
        const AT_ONCE: usize = 4;
        let one = || PutBack::new(made());
        Self(at_once([&one; AT_ONCE]))
    }

    /// What `held_before` comes to for each thing that a run of the writer does, until it
    /// answers that there is no such one.
    fn at_each_effect<T: Send>(
        &self,
        held_before: impl Fn(&Weave, usize) -> Option<T> + Sync,
    ) -> Vec<T> {
        self.at_each(1.., held_before)
    }

    fn at_each<T: Send>(
        &self,
        effects: impl Iterator<Item = usize> + Clone + Send,
        held_before: impl Fn(&Weave, usize) -> Option<T> + Sync,
    ) -> Vec<T> {
        let (held_before, weaves) = (&held_before, self.0.len());
        let each = self.0.iter().enumerate().map(|(first, weave)| {
            let its_own = effects.clone().skip(first).step_by(weaves);
            move || -> Vec<T> {
                its_own
                    .map_while(|nth| held_before(weave.as_made(), nth))
                    .collect()
            }
        });
        at_once(each).into_iter().flatten().collect()
    }
}

#[cfg(all(unix, feature = "test-pause"))]
fn at_once<T: Send>(all: impl IntoIterator<Item = impl FnOnce() -> T + Send>) -> Vec<T> {
    std::thread::scope(|scope| {
        let runs: Vec<_> = all.into_iter().map(|one| scope.spawn(one)).collect();
        runs.into_iter().map(|run| run.join().unwrap()).collect()
    })
}

#[cfg(all(unix, feature = "test-pause"))]
fn held(args: &[&str], at: &Path, (weave, nth): (&Weave, usize)) -> Option<common::pause::Paused> {
    let mut cmd = common::rwv_std();
    cmd.args(args).current_dir(at);
    let pause = weave.outside().join("pause");
    common::pause::Paused::spawn(cmd, &format!("effect-{nth}"), &pause).ok()
}

/// Each file of a person's below `root`, and each folder that only they have files in,
/// with its mode, when it was written and what it holds.
#[cfg(all(unix, feature = "test-pause"))]
fn of_a_person(root: &Path) -> Vec<(PathBuf, u32, std::time::SystemTime, Vec<u8>)> {
    let mut all = all_in(root);
    all.retain(|(at, ..)| {
        let name = at.file_name().unwrap().to_string_lossy();
        let is_theirs = at.is_file() || at.ends_with("cache") || at.ends_with("cache/deep");
        is_theirs && name != ".git" && !name.starts_with(".rwv-")
    });
    let written = |at: &Path| at.symlink_metadata().unwrap().modified().unwrap();
    all.into_iter()
        .map(|(at, mode, holds)| {
            let when = written(&at);
            (at, mode, when, holds)
        })
        .collect()
}

#[cfg(all(unix, feature = "test-pause"))]
const SECRET: &str = "only in this .env\n";

#[cfg(all(unix, feature = "test-pause"))]
impl Weave {
    /// With an ignored file in a member and one at the root, an edit, a new file, and a
    /// folder in which only ignored files stand.
    fn with_what_is_nowhere_else() -> Self {
        use std::fs::Permissions;
        use std::os::unix::fs::PermissionsExt;
        let weave = Self::new();
        let exclude = weave.clone_of(LIB).join(".git/info/exclude");
        std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
        std::fs::write(exclude, ".env\ncache/\n").unwrap();
        let lib = weave.at(LIB);
        std::fs::create_dir_all(lib.join("cache/deep")).unwrap();
        for (file, text, mode) in [
            (lib.join(".env"), SECRET, Permissions::from_mode(0o600)),
            (weave.at(".env"), SECRET, Permissions::from_mode(0o640)),
            (
                lib.join("cache/deep/module"),
                MINE,
                Permissions::from_mode(0o444),
            ),
            (lib.join("new.txt"), MINE, Permissions::from_mode(0o604)),
            (lib.join("README.md"), MINE, Permissions::from_mode(0o644)),
            (lib.join("README"), MINE, Permissions::from_mode(0o644)),
        ] {
            std::fs::write(&file, text).unwrap();
            let long_ago = std::time::SystemTime::UNIX_EPOCH;
            let long_ago = long_ago + std::time::Duration::from_secs(1_000_000_000);
            let opened = std::fs::File::open(&file).unwrap();
            opened.set_modified(long_ago).unwrap();
            std::fs::set_permissions(&file, mode).unwrap();
        }
        weave
    }

    /// Whether a command that only reads says that the next one that writes takes the
    /// delete back, or `None` where it says nothing of one.
    fn says_it_goes_back(&self) -> Option<bool> {
        let [status, doctor] = ["status", "doctor"].map(|verb| {
            let told = describe(&run(&[verb], self.primary()));
            let [back, on] = ["takes it back", "writes ends it"].map(|said| told.contains(said));
            assert!(!(back && on), "{told}");
            (back || on).then_some(back)
        });
        assert_eq!(status, doctor);
        status
    }

    fn tip_of(&self, repo: &str) -> Option<String> {
        let clone = self.clone_of(repo);
        let tip = ["for-each-ref", "--format=%(objectname)"];
        let tip = common::git_in(&clone, &[&tip[..], &["refs/heads/proj--seat"]].concat());
        (!tip.is_empty()).then_some(tip)
    }
}

/// What stands below the words that lead to it.
#[cfg(all(unix, feature = "test-pause"))]
fn line_that_deletes(said: &str) -> String {
    let after = said.split("to delete it after all:\n").nth(1);
    let line = after.and_then(|after| after.lines().next());
    line.unwrap_or_else(|| panic!("{said}")).trim().to_owned()
}

#[cfg(all(unix, feature = "test-pause"))]
const WITH_ALL: [&str; 7] = [
    "workweave",
    "delete",
    "seat",
    "--project",
    "proj",
    "--discard-uncommitted",
    "--discard-unrecognized",
];

/// Killed before each thing that it does, the next command takes it back with all that was
/// in it, until it was through: then nothing of it stands. One made out of it is led on in
/// both places that say so.
#[cfg(all(unix, feature = "test-pause"))]
#[test]
fn a_delete_killed_before_any_of_its_effects_is_taken_back_until_it_is_through() {
    let rounds = Rounds::in_weaves(|| {
        let weave = Weave::with_what_is_nowhere_else();
        succeed(
            &["workweave", "create", "kid", "--target", "main"],
            &weave.seat(),
        );
        weave
    });
    let mut went = rounds.at_each_effect(|weave, nth| {
        let before = of_a_person(&weave.seat());
        let tips = [APP, LIB, PROJECT].map(|repo| weave.tip_of(repo));
        held(&WITH_ALL, weave.primary(), (weave, nth))?.kill();
        let goes_back = weave.says_it_goes_back();

        let told = describe(&succeed(&["lock"], weave.primary()));

        let said = format!("{nth}: {told}");
        let is_gone = !weave.seat().exists();
        assert_eq!(is_gone, goes_back == Some(false), "{said}");
        assert_eq!(
            told.contains("is taken back now"),
            goes_back == Some(true),
            "{said}"
        );
        if !is_gone {
            assert!(weave.has_all_its_checkouts(), "{said}");
            assert_eq!(of_a_person(&weave.seat()), before, "{said}");
            assert_eq!(
                [APP, LIB, PROJECT].map(|repo| weave.tip_of(repo)),
                tips,
                "{said}"
            );
            assert_eq!(weave.kept(LIB, "README.md"), Vec::<String>::new(), "{said}");
        }
        let kid = weave.container().join("proj--kid");
        let marker = std::fs::read_to_string(kid.join(".rwv-workweave")).unwrap();
        let index = weave.clone_of(PROJECT).join(".git/rwv-workweave-index");
        let index = std::fs::read_to_string(index).unwrap();
        for says in [&marker, &index] {
            assert_eq!(says.contains("proj--seat"), !is_gone, "{said}\n{says}");
        }

        if !is_gone {
            let again = match goes_back {
                Some(_) => {
                    let line = line_that_deletes(&told);
                    common::run_advised(&line, weave.primary())
                }
                None => run(&WITH_ALL, weave.primary()),
            };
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
        Some((nth, goes_back))
    });
    went.sort_unstable_by_key(|(nth, _)| *nth);
    let ends: Vec<_> = went.iter().map(|(_, goes_back)| *goes_back).collect();
    let mut runs = ends.clone();
    runs.dedup();
    // The last is killed once its entry is gone too.
    assert!(
        runs.starts_with(&[None, Some(true), Some(false)]) && runs.len() <= 4,
        "{ends:?}"
    );
}

/// Killed in the removal, the landing stays done and the workweave comes back, and then goes
/// with `--continue` or the landing is taken back, from either end.
#[cfg(all(unix, feature = "test-pause"))]
#[test]
fn a_retire_killed_in_its_removal_leaves_the_landing_done_and_the_workweave_whole() {
    let rounds = Rounds::in_weaves(|| {
        let weave = Weave::new();
        std::fs::write(weave.at(APP).join("work.txt"), MINE).unwrap();
        common::git_in(weave.at(APP), &["add", "work.txt"]);
        common::git_in(weave.at(APP), &["commit", "-qm", "work"]);
        let exclude = weave.clone_of(LIB).join(".git/info/exclude");
        std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
        std::fs::write(exclude, ".env\n").unwrap();
        std::fs::write(weave.at(LIB).join(".env"), SECRET).unwrap();
        weave
    });
    let went = rounds.at_each_effect(|weave, nth| {
        let before = of_a_person(&weave.at(LIB));
        let killed = held(&["land", "--retire"], &weave.seat(), (weave, nth))?.kill();
        let has_landed = || weave.clone_of(APP).join("work.txt").exists();
        if !has_landed() {
            return Some(None);
        }
        let goes_back = weave.says_it_goes_back();

        let next = succeed(&["lock"], weave.primary());

        let said = [&killed, &next].map(describe).join("\n");
        let said = format!("{nth}: {said}");
        assert!(has_landed(), "{said}");
        if goes_back == Some(true) {
            assert!(weave.has_all_its_checkouts(), "{said}");
            assert_eq!(of_a_person(&weave.at(LIB)), before, "{said}");
            assert!(said.contains("what it landed stands"), "{said}");
            let typed = match nth % 3 {
                0 => succeed(&["abort"], weave.primary()),
                1 => succeed(&["abort"], &weave.seat()),
                _ => {
                    let line = line_that_deletes(&said);
                    common::run_advised(&line, weave.primary())
                }
            };
            let typed_so = describe(&typed);
            assert!(typed.status.success(), "{said}\n{typed_so}");
            let is_aborted = nth % 3 != 2;
            assert_eq!(has_landed(), !is_aborted, "{said}\n{typed_so}");
            assert_eq!(weave.seat().exists(), is_aborted, "{said}\n{typed_so}");
            if is_aborted {
                assert_eq!(of_a_person(&weave.at(LIB)), before, "{said}\n{typed_so}");
            }
        } else if goes_back == Some(false) {
            assert!(!weave.seat().exists(), "{said}");
            assert_eq!(weave.branches(), 0, "{said}");
        }
        succeed(&["lock"], weave.primary());
        Some(goes_back)
    });
    for end in [true, false] {
        assert!(went.contains(&Some(end)), "{went:?}");
    }
}

/// Whoever reads it in the workweave has to leave that first, and types it elsewhere.
#[cfg(all(unix, feature = "test-pause"))]
#[test]
fn a_retire_taken_back_by_a_command_in_the_workweave_names_a_line_for_anywhere() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    let first = AtomicUsize::new(usize::MAX);
    let found = Rounds::in_weaves(Weave::new).at_each_effect(|weave, nth| {
        if nth > first.load(Relaxed) {
            return None;
        }
        held(&["land", "--retire"], &weave.seat(), (weave, nth))
            .expect("it takes the workweave away at some effect")
            .kill();
        let is_whole = weave.has_all_its_checkouts();
        let goes_back = is_whole && weave.says_it_goes_back() == Some(true);
        Some(goes_back.then(|| {
            first.fetch_min(nth, Relaxed);
            let goes_on = run(&["land", "--continue"], &weave.seat());
            (nth, describe(&goes_on))
        }))
    });
    let found = found.into_iter().flatten();
    let (_, said) = found.min_by_key(|(nth, _)| *nth).unwrap();
    let line = line_that_deletes(&said);
    assert!(line.starts_with("rwv -C "), "{said}");
    assert!(line.ends_with(" land --continue"), "{said}");
}

/// Somebody who types no rwv between the kill and the next command: what they put there
/// stays, a branch they made anew too, and what the delete had moved lies where it's said.
#[cfg(all(unix, feature = "test-pause"))]
#[test]
fn what_somebody_put_in_the_place_of_a_delete_cut_short_stays_beside_what_it_took() {
    let rounds = Rounds::in_weaves(Weave::with_what_is_nowhere_else);
    let killed = rounds.at_each_effect(|weave, nth| {
        held(&WITH_ALL, weave.primary(), (weave, nth))?.kill();
        let goes_back = weave.says_it_goes_back() == Some(true);
        let has_room_for_a_branch = goes_back && weave.tip_of(LIB).is_none();
        let has_room_for_a_folder = goes_back && !weave.at(LIB).exists();
        Some((nth, has_room_for_a_branch, has_room_for_a_folder))
    });
    for put in ["a folder", "a clone", "a branch", "a workweave", "a lock"] {
        let has_room = killed
            .iter()
            .filter(|(_, for_a_branch, for_a_folder)| match put {
                "a branch" | "a lock" => *for_a_branch,
                _ => *for_a_folder,
            });
        let has_room: Vec<usize> = has_room.map(|(nth, ..)| *nth).collect();
        assert!(!has_room.is_empty(), "{put}: {killed:?}");
        rounds.at_each(has_room.into_iter(), |weave, nth| {
            let before = of_a_person(&weave.seat());
            let tips = [APP, LIB, PROJECT].map(|repo| weave.tip_of(repo));
            let held = held(&WITH_ALL, weave.primary(), (weave, nth));
            held.expect("the same delete does as much").kill();
            let at = weave.at(LIB);
            let clone = weave.clone_of(LIB);
            let theirs = [&at.join("theirs.txt"), &weave.at("theirs.txt")];
            if put == "a workweave" {
                let create = ["workweave", "create", "seat", "--project", "proj"];
                let create = run(&create, weave.primary());
                let said = format!("{nth}: {}", describe(&create));
                assert!(!create.status.success(), "{said}");
                assert!(said.contains("is taken back now"), "{said}");
                assert_eq!(of_a_person(&weave.seat()), before, "{said}");
                return Some(());
            }
            if put == "a lock" {
                let lock = clone.join(".git/refs/heads/proj--seat.lock");
                std::fs::write(&lock, "").unwrap();
                let refused = run(&["lock"], weave.primary());
                let said = format!("{nth}: {}", describe(&refused));
                assert!(!refused.status.success(), "{said}");
                assert!(said.contains("proj--seat.lock"), "{said}");
                std::fs::remove_file(lock).unwrap();
                let next = describe(&succeed(&["lock"], weave.primary()));
                assert!(next.contains("is taken back now"), "{said}\n{next}");
                assert_eq!(of_a_person(&weave.seat()), before, "{said}\n{next}");
                return Some(());
            }
            let one = common::git_in(&clone, &["commit-tree", "HEAD^{tree}", "-m", "theirs"]);
            match put {
                "a folder" => std::fs::create_dir_all(&at).unwrap(),
                "a clone" => {
                    let from = common::file_url(&clone);
                    let to = at.to_str().unwrap();
                    common::git_in(weave.outside(), &["clone", "-q", &from, to]);
                }
                _ => {
                    common::git_in(&clone, &["branch", "proj--seat", &one]);
                }
            }
            if put != "a branch" {
                for file in theirs {
                    std::fs::write(file, "theirs").unwrap();
                }
            }

            let next = run(&["lock"], weave.primary());

            let said = format!("{put}, {nth}: {}", describe(&next));
            assert!(said.contains("is taken back now"), "{said}");
            let secrets = [".env", "cache/deep/module", "new.txt", "README"];
            let lies = |file: &str| {
                let texts = [SECRET, MINE];
                let is_it = |at: &Path| {
                    std::fs::read_to_string(at).is_ok_and(|text| texts.contains(&text.as_str()))
                };
                let aside = said
                    .split_whitespace()
                    .map(|word| word.trim_end_matches([':', ',']));
                let aside = aside.filter(|word| word.contains("/old/")).map(Path::new);
                is_it(&at.join(file)) || aside.into_iter().any(|aside| is_it(&aside.join(file)))
            };
            for file in secrets {
                assert!(lies(file), "{file}: {said}");
            }
            assert_eq!(
                std::fs::read_to_string(weave.at(".env")).unwrap(),
                SECRET,
                "{said}"
            );
            if put == "a branch" {
                assert_eq!(weave.tip_of(LIB).as_deref(), Some(&one[..]), "{said}");
                let others = [weave.tip_of(APP), weave.tip_of(PROJECT)];
                assert_eq!(others, [tips[0].clone(), tips[2].clone()], "{said}");
            } else {
                for file in theirs {
                    assert_eq!(std::fs::read_to_string(file).unwrap(), "theirs", "{said}");
                }
                assert_eq!(
                    [APP, LIB, PROJECT].map(|repo| weave.tip_of(repo)),
                    tips,
                    "{said}"
                );
                assert!(!said.contains("to delete it after all"), "{said}");
            }
            Some(())
        });
    }
}

/// What is saved in a checkout has the delete stop, until that is gone and nobody can
/// save there. What comes beside them keeps the folder, and is named.
#[cfg(all(unix, feature = "test-pause"))]
#[test]
fn what_somebody_saves_while_a_delete_runs_is_never_lost() {
    let args = [&DELETE[..], &["--json"]].concat();
    let rounds = Rounds::in_weaves(Weave::new);
    for (file, ends_with) in [
        (format!("{LIB}/README.md"), 1),
        (format!("{LIB}/since.txt"), 1),
        ("since.txt".to_owned(), 3),
    ] {
        let ends = rounds.at_each_effect(|weave, nth| {
            let held = held(&args, weave.primary(), (weave, nth))?;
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

/// Nothing of a person's is in folders alone.
#[cfg(all(unix, feature = "test-pause"))]
#[test]
fn a_root_left_with_folders_alone_is_told_as_one_to_remove() {
    let ends = Rounds::in_weaves(Weave::new).at_each_effect(|weave, nth| {
        let held = held(&DELETE, weave.primary(), (weave, nth))?;
        let is_made = std::fs::create_dir(weave.at("empty")).is_ok();
        let out = held.release();

        let said = format!("{nth}: {}", describe(&out));
        if out.status.code() != Some(3) {
            return Some(false);
        }
        assert!(is_made && weave.at("empty").is_dir(), "{said}");
        assert!(said.contains("and no file is left in it"), "{said}");
        assert!(!said.contains("what is left in it is yours"), "{said}");
        Some(true)
    });
    assert!(ends.contains(&true), "{ends:?}");
}

/// What keeps a member's folder in its place has all of it stay, and once that is settled
/// the line to type takes it away, typed in the primary.
#[cfg(unix)]
#[test]
fn a_member_whose_folder_cant_be_moved_keeps_the_workweave_and_the_line_to_type_is_named() {
    use std::fs::{set_permissions, Permissions};
    use std::os::unix::fs::PermissionsExt;
    for args in [&["land", "--retire"][..], &DELETE] {
        let weave = Weave::new();
        let at = match args[0] {
            "land" => weave.seat(),
            _ => weave.primary().to_path_buf(),
        };
        let above = weave.at(LIB).parent().unwrap().to_path_buf();
        set_permissions(&above, Permissions::from_mode(0o555)).unwrap();
        let out = run(args, &at);
        set_permissions(&above, Permissions::from_mode(0o755)).unwrap();
        let said = format!("{args:?}: {}", describe(&out));
        assert_eq!(out.status.code(), Some(1), "{said}");
        assert!(weave.has_all_its_checkouts(), "{said}");
        let out = common::run_advised(&way_on(&said, args), weave.primary());
        assert!(out.status.success(), "{said}\n{}", describe(&out));
        assert!(!weave.seat().exists(), "{said}");
    }
}

/// The line that takes the workweave away after all, which for a delete is the same again.
fn way_on(said: &str, args: &[&str]) -> String {
    match args[0] {
        "land" => {
            let line = said.split("Leave its folder first, then `").nth(1);
            let line = line.and_then(|line| line.split('`').next());
            line.unwrap_or_else(|| panic!("{said}")).to_owned()
        }
        _ => format!("rwv {}", args.join(" ")),
    }
}

/// Held as the system holds the folder that a shell stands in, which it then neither
/// renames nor removes.
#[cfg(windows)]
fn stood_in(folder: &Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    const SHARES_READING_AND_WRITING: u32 = 0x1 | 0x2;
    const OPENS_FOLDERS: u32 = 0x0200_0000;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(SHARES_READING_AND_WRITING)
        .custom_flags(OPENS_FOLDERS)
        .open(folder)
        .unwrap()
}

/// All goes but the empty folder itself, which is no workweave to anything typed later.
#[cfg(windows)]
#[test]
fn a_workweave_goes_from_under_a_shell_that_stands_in_its_root() {
    for args in [&["land", "--retire"][..], &DELETE] {
        let weave = Weave::new();
        let at = match args[0] {
            "land" => weave.seat(),
            _ => weave.primary().to_path_buf(),
        };
        let shell = stood_in(&weave.seat());
        let out = run(args, &at);
        let said = format!("{args:?}: {}", describe(&out));
        assert_eq!(out.status.code(), Some(3), "{said}");
        assert!(said.contains("and no file is left in it"), "{said}");
        let left = std::fs::read_dir(weave.seat()).unwrap().count();
        assert_eq!(left, 0, "{said}");

        succeed(&["doctor", "--fix"], weave.primary());
        drop(shell);
        succeed(
            &["workweave", "create", "seat", "--project", "proj"],
            weave.primary(),
        );
        assert!(weave.has_all_its_checkouts(), "{said}");
    }
}

/// It is waited for once, and not for each thing that goes or comes back.
#[cfg(windows)]
#[test]
fn a_shell_that_stands_in_a_member_keeps_the_workweave_and_is_told_to_leave() {
    for args in [&["land", "--retire"][..], &DELETE] {
        let weave = Weave::new();
        let at = match args[0] {
            "land" => weave.seat(),
            _ => weave.primary().to_path_buf(),
        };
        let shell = stood_in(&weave.at(LIB));
        let began = std::time::Instant::now();
        let out = run(args, &at);
        let took = began.elapsed();
        let said = format!("{args:?}, {took:?}: {}", describe(&out));
        assert_eq!(out.status.code(), Some(1), "{said}");
        assert!(weave.has_all_its_checkouts(), "{said}");
        assert!(took < std::time::Duration::from_secs(19), "{said}");
        drop(shell);
        let out = common::run_advised(&way_on(&said, args), weave.primary());
        assert!(out.status.success(), "{said}\n{}", describe(&out));
        assert!(!weave.seat().exists(), "{said}");
    }
}

/// A landing that retires stops over what is saved in a checkout, and is then taken back
/// from either end; once the checkouts are gone it is done, and what is saved in the place
/// of one stays there.
#[cfg(all(unix, feature = "test-pause"))]
#[test]
fn what_somebody_saves_while_a_retire_runs_stops_it_or_stays_where_the_checkout_was() {
    let file = format!("{LIB}/README.md");
    let rounds = Rounds::in_weaves(|| {
        let weave = Weave::new();
        std::fs::write(weave.at(APP).join("work.txt"), MINE).unwrap();
        common::git_in(weave.at(APP), &["add", "work.txt"]);
        common::git_in(weave.at(APP), &["commit", "-qm", "work"]);
        weave
    });
    let ends = rounds.at_each_effect(|weave, nth| {
        let held = held(&["land", "--retire"], &weave.seat(), (weave, 3 * nth - 2))?;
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
                assert!(
                    way_on(&said, &["land"]).ends_with("land --continue"),
                    "{said}"
                );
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

/// Who stands in a checkout's folder as that is moved aside saves there. Where that is
/// kept, the command says so with its exit status too.
#[cfg(all(unix, feature = "test-pause"))]
#[test]
fn what_is_saved_in_a_checkout_that_lies_aside_is_left_and_the_exit_status_says_so() {
    let rounds = Rounds::in_weaves(Weave::new);
    for args in [&["land", "--retire"][..], &DELETE] {
        let ends = rounds.at_each_effect(|weave, nth| {
            let at = match args[0] {
                "land" => weave.seat(),
                _ => weave.primary().to_path_buf(),
            };
            let held = held(args, &at, (weave, nth))?;
            let container = std::fs::read_dir(weave.container()).unwrap();
            let mut asides = container.map(|entry| entry.unwrap().path().join("old"));
            let lies = asides.find(|old| old.exists());
            let Some(lies) = lies.filter(|old| !all_in(old).is_empty()) else {
                return Some(None);
            };
            let mut readmes = all_in(&lies).into_iter().map(|(at, ..)| at);
            let Some(readme) = readmes.find(|at| at.ends_with(format!("{LIB}/README"))) else {
                return Some(None);
            };
            std::fs::write(&readme, MINE).unwrap();

            let out = held.release();

            let said = format!("{args:?}, {nth}: {}", describe(&out));
            let is_mine = |(_, _, text): &(PathBuf, u32, Vec<u8>)| text == MINE.as_bytes();
            if !all_in(&weave.container()).iter().any(is_mine) {
                return Some(None);
            }
            assert_ne!(out.status.code(), Some(0), "{said}");
            assert!(said.contains(LIB), "{said}");
            Some(out.status.code())
        });
        assert!(ends.contains(&Some(3)), "{args:?}: {ends:?}");
    }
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
