//! A restore a kill cut short on the jj engine, met by other commands before it
//! is run again: the next that writes in the repository finishes it or puts it
//! back and says which, one that only reads says it and writes nothing, and
//! where it can be neither every one that writes refuses until it is given up,
//! which removes nothing the restore had set aside.

use crate::backup_restore_test::{describe, run, succeed, taken_back, Weave, ALPHA};
use crate::common;
use crate::common::unchanged::{assert_unchanged, everything};
use std::path::PathBuf;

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
        assert!(
            weave.backup_names().contains(&taken_back(&name)),
            "{point}: {said}"
        );
    }
}

/// The note of the write does not read: every command that writes there refuses
/// and names it, one that only reads names it and writes nothing, and giving the
/// write up removes nothing of it.
#[test]
fn a_restore_that_cannot_be_settled_refuses_every_write_until_it_is_given_up() {
    let (weave, name) = killed("restorebackup-index");
    let git_dir = weave.alpha().join(".git");
    let aside = git_dir.join("rwv-store-old");
    std::fs::write(note(&weave), "{").unwrap();
    let kept = everything(&aside);
    let text = |held: &Vec<u8>| String::from_utf8_lossy(held).replace("\r\n", "\n");
    assert!(kept.values().any(|held| text(held) == AS_COMMITTED));
    let alpha = weave.alpha().display().to_string();
    let names = [&alpha, "rwv-store-writing", "--abandon-interrupted"];

    let before = everything(weave.tmp.path());
    for args in READERS {
        let said = describe(&run(args, &weave.ws));
        assert_unchanged(&before, weave.tmp.path(), &said);
        assert_says(&said, &names);
    }
    for args in [
        &["lock", "--dirty"][..],
        &["restore-point", "restore", ALPHA, &name, "--merge"],
        &["restore-point", "drop", ALPHA, &name],
        &["restore-point", "prune"],
        &["workweave", "create", "--project", "demo", "wip"],
        &["fetch"],
        &["update"],
        &["doctor", "--fix"],
    ] {
        let out = run(args, &weave.ws);
        let said = format!("rwv {args:?}: {}", describe(&out));
        assert!(!out.status.success(), "{said}");
        assert_says(&said, &names);
        assert_eq!(std::fs::read(note(&weave)).unwrap(), b"{", "{said}");
        assert_unchanged(&kept, &aside, &said);
    }

    let out = run(&["doctor", "--fix", "--abandon-interrupted"], &weave.ws);

    let said = describe(&out);
    let given_up = git_dir.join("rwv-store-given-up").join("1");
    assert_says(
        &said,
        &[&alpha, "stands as it is now", given_up.to_str().unwrap()],
    );
    assert!(!note(&weave).exists() && !aside.exists(), "{said}");
    assert_eq!(weave.read("b.txt"), EDITED, "it stands: {said}");
    let told = std::fs::read(given_up.join("rwv-store-writing")).unwrap();
    assert_eq!(told, b"{", "{said}");
    let place = given_up.join(".git");
    let moved = kept
        .into_iter()
        .map(|(path, text)| (place.join(path.strip_prefix(&aside).unwrap()), text))
        .collect();
    assert_unchanged(&moved, &place, &said);
    succeed(&["lock", "--dirty"], &weave.ws);
}

/// Somebody who removed the lock a kill left and used git there since keeps
/// the checkout, and rwv does not say it put it back.
#[test]
fn a_checkout_used_since_a_kill_is_left_and_said_to_be() {
    let (weave, _) = killed("restorebackup-index");
    std::fs::remove_file(weave.alpha().join(".git/index.lock")).unwrap();
    weave.git(&["commit", "-qam", "mine"]);

    let said = describe(&run(&["lock"], &weave.ws));

    assert_says(&said, &["it was used since, and is left as it is"]);
    assert!(!said.contains("put back"), "{said}");
    assert_eq!(weave.read("b.txt"), EDITED, "{said}");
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
    std::fs::write(home.join(".git/rwv-store-writing"), "{").unwrap();

    let said = describe(&run(&["abort"], &seat));
    assert_says(&said, &["rwv-store-writing", "--abandon-interrupted"]);
    assert!(git_dir.join("rwv-store-old").exists(), "{said}");

    let out = run(&["abort", "--abandon-interrupted"], &seat);

    let said = describe(&out);
    let aside = common::under("rwv-store-given-up", "1")
        .display()
        .to_string();
    assert_says(&said, &["It is given up", &aside]);
    let kept = home.join(".git/rwv-store-given-up/1");
    let id = git_dir.file_name().unwrap();
    assert!(kept.join(id).join("private/HEAD").exists(), "{said}");
    assert!(out.status.success(), "{said}");
    assert_eq!(common::git_in(&app, &["rev-parse", "HEAD"]), tip, "{said}");
    let said = describe(&run(&["status"], &seat));
    assert!(!said.contains("in progress"), "{said}");
}
