//! A restore a kill cut short on the jj engine, met by other commands before it
//! is run again: the next that writes in the repository finishes it or puts it
//! back and says which, one that only reads says it and writes nothing, and
//! where it can be neither every one that writes refuses until it is given up,
//! which removes nothing the restore had set aside.

use crate::backup_restore_test::{describe, run, succeed, taken_back, Weave, ALPHA};
use crate::common;
use crate::common::unchanged::{assert_unchanged, everything};
use std::path::{Path, PathBuf};

const EDITED: &str = "one edited\ntwo\nthree\nfour\nfive\n";
const AS_COMMITTED: &str = "one\ntwo\nthree\nfour\nfive\n";
const READERS: [&[&str]; 3] = [&["status"], &["doctor"], &["log"]];

/// A take-back of a set-aside, killed at `point`.
fn killed(point: &str) -> (Weave, String) {
    let weave = Weave::new();
    let name = weave.set_aside();
    let killed = weave.spawn_restore(&[&name, "--merge"], point).kill();
    assert!(!killed.status.success());
    (weave, name)
}

fn note(weave: &Weave) -> PathBuf {
    weave.alpha().join(".git/rwv-store-writing")
}

fn assert_says(said: &str, parts: &[&str]) {
    for part in parts {
        assert!(said.contains(part), "no {part:?} in {said}");
    }
}

#[test]
fn the_next_command_that_writes_says_whether_it_finished_a_restore_or_put_it_back() {
    for (point, says, stands) in [
        (
            "restorebackup-marked",
            "is put back as it was before",
            AS_COMMITTED,
        ),
        (
            "restorebackup-index",
            "is put back as it was before",
            AS_COMMITTED,
        ),
        ("restorebackup-renamed", "it is finished now", EDITED),
    ] {
        let (weave, name) = killed(point);
        let before = everything(weave.tmp.path());
        for args in READERS {
            let said = describe(&run(args, &weave.ws));
            assert_unchanged(&before, weave.tmp.path(), &said);
            assert_says(&said, &["write", "was cut short there", &name]);
        }

        let out = run(&["lock", "--dirty"], &weave.ws);

        let said = describe(&out);
        assert!(out.status.success(), "{point}: {said}");
        let alpha = weave.alpha().display().to_string();
        assert_says(&said, &[&alpha, &name, says]);
        assert_eq!(weave.read("b.txt"), stands, "{point}");
        assert!(!note(&weave).exists(), "{point}");
        let said = describe(&run(&["lock", "--dirty"], &weave.ws));
        assert!(!said.contains("cut short"), "it is said once: {said}");

        let said = describe(&run(
            &["restore-point", "restore", ALPHA, &name, "--merge"],
            &weave.ws,
        ));
        assert_eq!(weave.read("b.txt"), EDITED, "{point}: {said}");
        assert_eq!(
            weave.backup_names().contains(&taken_back(&name)),
            true,
            "{point}: {said}"
        );
    }
}

/// Every file below `dir`, by its name there, with its text.
fn texts(dir: &Path) -> Vec<(String, String)> {
    everything(dir)
        .into_iter()
        .map(|(path, text)| {
            let path = path.strip_prefix(dir).unwrap().to_str().unwrap().to_owned();
            (
                path.replace('\\', "/"),
                String::from_utf8_lossy(&text).into_owned(),
            )
        })
        .collect()
}

/// Whichever part is lost, and with HEAD moved already, which reads like a
/// checkout used since once the killed command's lock is gone.
#[test]
fn a_restore_that_cannot_be_settled_refuses_every_write_until_it_is_given_up() {
    for (lost, whole) in [
        ("index", false),
        ("note", false),
        ("f0", false),
        ("index", true),
    ] {
        let weave = Weave::new();
        let (name, point, how, files) = match whole {
            true => {
                let kept = weave.backup_of_edits();
                weave.git(&["reset", "-q", "--hard"]);
                let files = &["a.txt", "b.txt"][..];
                (kept, "restorebackup-head", "--whole", files)
            }
            false => {
                let name = weave.set_aside();
                (name, "restorebackup-index", "--merge", &["b.txt"][..])
            }
        };
        let restore = ["restore-point", "restore", ALPHA, &name, how];
        assert!(!weave
            .spawn_restore(&[&name, how], point)
            .kill()
            .status
            .success());
        let git_dir = weave.alpha().join(".git");
        let aside = git_dir.join("rwv-store-old");
        let named = match lost {
            "note" => {
                std::fs::write(note(&weave), "{").unwrap();
                "rwv-store-writing".to_owned()
            }
            _ => {
                std::fs::remove_file(aside.join(lost)).unwrap();
                format!("rwv-store-old/{lost}")
            }
        };
        let kept = texts(&aside);
        let told = std::fs::read(note(&weave)).unwrap();
        let alpha = weave.alpha().display().to_string();
        let names = [&alpha, &named, "--abandon-interrupted"];

        let before = everything(weave.tmp.path());
        for args in READERS {
            let said = describe(&run(args, &weave.ws));
            assert_unchanged(&before, weave.tmp.path(), &said);
            assert_says(&said, &["was cut short there", names[1], names[2]]);
        }
        let mut silent = Vec::new();
        for args in [
            &["lock", "--dirty"][..],
            &["lock", "--commit"],
            &restore,
            &["restore-point", "drop", ALPHA, &name],
            &["restore-point", "prune"],
            &["workweave", "create", "--project", "demo", "wip"],
            &["fetch"],
            &["update"],
            &["doctor", "--fix"],
        ] {
            let out = run(args, &weave.ws);
            let said = format!("{lost}, rwv {args:?}: {}", describe(&out));
            if out.status.success() || !names.iter().all(|part| said.contains(part)) {
                silent.push(said.clone());
            }
            assert_eq!(std::fs::read(note(&weave)).unwrap(), told, "{said}");
            assert_eq!(texts(&aside), kept, "{said}");
            assert_eq!(weave.read("b.txt"), EDITED, "{said}");
        }
        assert!(silent.is_empty(), "{}", silent.join("\n"));

        let out = run(&["doctor", "--fix", "--abandon-interrupted"], &weave.ws);

        let said = format!("{lost}: {}", describe(&out));
        let given_up = git_dir.join("rwv-store-given-up/1");
        assert_says(
            &said,
            &[
                &alpha,
                &named,
                "stands as it is now",
                given_up.to_str().unwrap(),
            ],
        );
        assert!(!note(&weave).exists() && !aside.exists(), "{said}");
        assert_eq!(weave.read("b.txt"), EDITED, "it stands: {said}");
        let place = |path: &str| {
            let of_a_file = path.strip_prefix('f').filter(|_| lost != "note");
            match of_a_file.and_then(|n| n.parse::<usize>().ok()) {
                Some(n) => format!("files/{}", files[n]),
                None => format!("git/{path}"),
            }
        };
        let mut all: Vec<_> = kept.iter().map(|(p, t)| (place(p), t.clone())).collect();
        let told = String::from_utf8(told).unwrap();
        all.push(("rwv-store-writing".to_owned(), told));
        all.sort();
        assert_eq!(texts(&given_up), all, "{said}");

        let said = describe(&run(&["status"], &weave.ws));
        assert!(!said.contains("cut short"), "{said}");
        if !whole {
            succeed(&["lock", "--dirty"], &weave.ws);
            weave.git(&["reset", "-q", "--hard"]);
            let said = describe(&run(&restore, &weave.ws));
            assert_eq!(weave.read("b.txt"), EDITED, "{said}");
        }
    }
}

/// An operation whose own write can't be settled is out of it by its abort,
/// with the flag; without it the abort refuses, naming the flag.
#[test]
fn an_abort_gives_up_a_write_of_its_operation_that_cannot_be_settled() {
    const APP: &str = "github/acme/app";
    let weave = common::build_workspace("proj", &[(APP, "owned")]);
    let make = ["workweave", "create", "--project", "proj", "seat"];
    succeed(&make, &weave.workspace);
    let root = weave.workspace.parent().unwrap();
    let seat = root.join(".workweaves/proj--seat");
    let (home, app) = (weave.workspace.join(APP), seat.join(APP));
    for (dir, file) in [(&home, "ahead.txt"), (&app, "two.txt")] {
        std::fs::write(dir.join(file), file).unwrap();
        common::git_in(dir, &["add", "."]);
        common::git_in(dir, &["commit", "-q", "-m", file]);
    }
    succeed(&["lock", "--commit"], &weave.workspace);
    let tip = common::git_in(&app, &["rev-parse", "HEAD"]);
    let mut sync = common::rwv_std();
    sync.args(["sync"])
        .current_dir(&seat)
        .env("RWV_TEST_PAUSE_IN", &app);
    let held = common::pause::Paused::spawn(sync, "store-index", &root.join("hold"));
    held.unwrap_or_else(|e| panic!("{e}")).kill();
    let git_dir = PathBuf::from(common::git_in(&app, &["rev-parse", "--absolute-git-dir"]));
    std::fs::remove_file(git_dir.join("rwv-store-old/index")).unwrap();

    let said = describe(&run(&["abort"], &seat));
    assert_says(&said, &["rwv-store-old/index", "--abandon-interrupted"]);
    assert!(git_dir.join("rwv-store-old").exists(), "{said}");

    let out = run(&["abort", "--abandon-interrupted"], &seat);

    let said = describe(&out);
    assert_says(&said, &["It is given up", "rwv-store-given-up/1"]);
    let kept = home.join(".git/rwv-store-given-up/1");
    let id = git_dir.file_name().unwrap();
    assert!(
        kept.join("worktrees")
            .join(id)
            .join("git/private/HEAD")
            .exists(),
        "{said}"
    );
    assert!(out.status.success(), "{said}");
    assert_eq!(common::git_in(&app, &["rev-parse", "HEAD"]), tip, "{said}");
    let said = describe(&run(&["status"], &seat));
    assert!(!said.contains("in progress"), "{said}");
}

/// What a kill leaves of a give-up is given up by the next command that writes,
/// and a second one goes beside the first.
#[test]
fn a_give_up_cut_short_is_done_by_the_next_command_that_writes() {
    let (weave, _) = killed("restorebackup-index");
    let git_dir = weave.alpha().join(".git");
    let first = git_dir.join("rwv-store-given-up/1");
    std::fs::create_dir_all(&first).unwrap();
    std::fs::write(first.join("rwv-store-writing"), "an earlier one's").unwrap();
    let second = git_dir.join("rwv-store-given-up/2");
    std::fs::create_dir_all(second.join("files")).unwrap();
    std::fs::rename(git_dir.join("rwv-store-old/f0"), second.join("files/b.txt")).unwrap();

    let out = run(&["lock", "--dirty"], &weave.ws);

    let said = describe(&out);
    assert!(out.status.success(), "{said}");
    assert_says(&said, &["It is given up", second.to_str().unwrap()]);
    assert_eq!(weave.read("b.txt"), EDITED, "{said}");
    let kept = std::fs::read_to_string(second.join("files/b.txt")).unwrap();
    assert_eq!(kept, AS_COMMITTED, "{said}");
    assert!(second.join("git/index").exists(), "{said}");
    assert!(second.join("rwv-store-writing").exists(), "{said}");
    let earlier = std::fs::read_to_string(first.join("rwv-store-writing")).unwrap();
    assert_eq!(earlier, "an earlier one's");
    assert!(!note(&weave).exists(), "{said}");
}

#[test]
fn a_checkout_git_is_at_work_in_is_waited_for_though_told_to_give_up() {
    let (weave, _) = killed("restorebackup-index");
    let git_dir = weave.alpha().join(".git");
    let lock = git_dir.join("index.lock");
    std::fs::remove_file(&lock).unwrap();
    std::fs::write(&lock, "git's").unwrap();

    let said = describe(&run(
        &["doctor", "--fix", "--abandon-interrupted"],
        &weave.ws,
    ));

    assert_says(&said, &["index.lock is held"]);
    assert!(note(&weave).exists(), "{said}");
    assert!(git_dir.join("rwv-store-old/f0").exists(), "{said}");
    std::fs::remove_file(&lock).unwrap();
    let said = describe(&run(
        &["doctor", "--fix", "--abandon-interrupted"],
        &weave.ws,
    ));
    assert_says(&said, &["is put back as it was before"]);
    assert_eq!(weave.read("b.txt"), AS_COMMITTED, "{said}");
}
