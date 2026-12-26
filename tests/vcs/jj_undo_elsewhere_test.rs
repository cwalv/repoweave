//! A plain `rwv undo` where the newest verb was run in a workspace that is
//! gone: it asks which one is meant, and takes back nothing.

use super::jj_log_test::{entries_of, primary, run_ok};
use super::jj_undo_test::{all, assert_same, at_primary, commit, id, in_seat, last, refused, said};
use super::jj_write_race_test::{git, ok, seat_of, write, Landing, APP};
use std::path::Path;

/// The entries `text` offers to take back, in its order.
fn offered(text: &str) -> Vec<String> {
    let lines = text.lines().map(str::trim);
    lines
        .filter_map(|line| line.strip_prefix("rwv undo "))
        .map(str::to_owned)
        .collect()
}

#[test]
fn after_a_retire_a_plain_undo_in_the_primary_names_the_landing_and_its_own_newest() {
    let l = Landing::new();
    let c = seat_of(&l.w, "c");
    let made = id(&last(&l));
    run_ok(&l, &["land", "--retire"]);
    let landed = id(&last(&l));
    let (stood, entries) = (all(&l), entries_of(&l).len());

    for args in [&["undo"][..], &["undo", "--dry-run"]] {
        let text = refused(&at_primary(&l, args), "undo-ambiguous");
        assert_eq!(offered(&text), [landed.clone(), made.clone()], "{text}");
        assert!(text.contains("`rwv land --retire`"), "{text}");
        assert!(text.contains("`rwv workweave create"), "{text}");
        assert_same(&all(&l), &stood, "after the refusal");
        assert_eq!(entries_of(&l).len(), entries, "{text}");
    }

    ok(&at_primary(&l, &["undo", &landed]));
    assert!(l.seat.join(APP).join("new.txt").exists());
    assert!(c.exists());
}

#[test]
fn the_older_one_is_taken_back_by_its_id_and_by_a_plain_undo_once_the_landing_is() {
    for by_id in [true, false] {
        let l = Landing::new();
        let c = seat_of(&l.w, "c");
        let made = id(&last(&l));
        run_ok(&l, &["land", "--retire"]);
        let landed = id(&last(&l));
        match by_id {
            true => ok(&at_primary(&l, &["undo", &made])),
            false => {
                ok(&at_primary(&l, &["undo", &landed]));
                ok(&at_primary(&l, &["undo"]));
            }
        }
        assert!(!c.exists(), "by its id: {by_id}");
    }
}

/// The primary's own entries are gone, as after thirty days.
#[test]
fn where_nothing_run_here_is_left_the_landing_alone_is_named() {
    let l = Landing::new();
    run_ok(&l, &["land", "--retire"]);
    let landed = id(&last(&l));
    let log = primary(&l).join(".rwv/log");
    for entry in entries_of(&l).iter().map(id).filter(|id| *id != landed) {
        std::fs::remove_file(log.join(format!("{entry}.json"))).unwrap();
    }
    let text = refused(&at_primary(&l, &["undo"]), "nothing-to-undo");
    assert_eq!(offered(&text), [landed], "{text}");
}

#[test]
fn a_verb_run_in_the_primary_after_the_retire_is_the_one_taken_back() {
    let l = Landing::new();
    run_ok(&l, &["land", "--retire"]);
    let c = seat_of(&l.w, "c");
    ok(&at_primary(&l, &["undo"]));
    assert!(!c.exists());
}

#[test]
fn a_landing_whose_workweave_stands_leaves_the_primarys_undo_alone() {
    let l = Landing::new();
    let c = seat_of(&l.w, "c");
    run_ok(&l, &["land"]);
    ok(&at_primary(&l, &["undo"]));
    assert!(!c.exists());
    assert!(l.seat.exists());
}

#[test]
fn a_workweave_takes_back_its_own_newest_after_another_retired() {
    let l = Landing::new();
    let c = seat_of(&l.w, "c");
    commit(&c.join(APP), "work.txt", "work\n");
    let lock = c.join("projects/proj/rwv.lock");
    let was = std::fs::read(&lock).unwrap();
    ok(&in_seat(&l, &c, &["lock"]));
    assert_ne!(std::fs::read(&lock).unwrap(), was);
    run_ok(&l, &["land", "--retire"]);
    ok(&in_seat(&l, &c, &["undo"]));
    assert_eq!(std::fs::read(&lock).unwrap(), was);
}

#[test]
fn a_workweave_another_landed_into_and_retired_asks_too() {
    let l = Landing::new();
    let parent = seat_of(&l.w, "parent");
    let in_parent = |args: &[&str]| ok(&in_seat(&l, &parent, args));
    in_parent(&["workweave", "create", "--project", "proj", "child"]);
    let made = id(&last(&l));
    let child = parent.parent().unwrap().join("proj--child");
    commit(&child.join(APP), "work.txt", "work\n");
    ok(&in_seat(&l, &child, &["land", "--retire"]));
    let landed = id(&last(&l));
    assert!(!child.exists());
    let text = refused(&in_seat(&l, &parent, &["undo"]), "undo-ambiguous");
    assert_eq!(offered(&text), [landed, made], "{text}");
}

/// A plain undo of the verb that made a workweave takes no work with it.
#[test]
fn a_workweave_with_work_in_it_is_not_undone() {
    type Prepare = fn(&Path);
    let works: [(&str, Prepare); 3] = [
        ("a.txt", |app| write(app, "a.txt", "half\n")),
        ("new.txt", |app| write(app, "new.txt", "half\n")),
        ("work.txt", |app| drop(commit(app, "work.txt", "work\n"))),
    ];
    for (named, prepare) in works {
        let l = Landing::new();
        let c = seat_of(&l.w, "c").join(APP);
        prepare(&c);
        let (stood, head) = (all(&l), git(&c, &["rev-parse", "HEAD"]));
        let out = at_primary(&l, &["undo"]);
        let text = refused(&out, "undo-blocked");
        assert!(text.contains(named), "{}", said(&out));
        assert_same(&all(&l), &stood, named);
        assert_eq!(git(&c, &["rev-parse", "HEAD"]), head);
    }
}

#[test]
fn a_delete_typed_inside_its_workweave_is_asked_about_in_the_primary() {
    let l = Landing::new();
    let c = seat_of(&l.w, "c");
    let made = id(&last(&l));
    ok(&in_seat(
        &l,
        &c,
        &["workweave", "delete", "--project", "proj", "c"],
    ));
    let deleted = id(&last(&l));
    assert!(!c.exists());
    let text = refused(&at_primary(&l, &["undo"]), "undo-ambiguous");
    assert_eq!(offered(&text), [deleted, made], "{text}");
}
