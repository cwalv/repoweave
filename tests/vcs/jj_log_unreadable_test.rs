//! An entry of the log this release cannot read, of an earlier version or with
//! a kind of change it does not know: never passed over where its verb is not
//! finished, in nobody's way where it is, and no dead end.

use super::jj_log_test::{conflicting, primary, run, run_ok, World};
use super::jj_undo_test::{all, assert_same, at_primary, commit, id, in_seat, last, refused, said};
use super::jj_write_race_test::{git, ok, seat_of, write, Landing, APP};
use crate::common::pause::Paused;
use crate::common::run_advised;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Output;

fn file_of(l: &Landing, id: &str) -> PathBuf {
    primary(l).join(format!(".rwv/log/{id}.json"))
}

#[derive(Debug, Clone, Copy)]
enum Unread {
    Version4,
    MadeUpKind,
    Torn,
}

/// Have the newest entry be one this release cannot read, and give its id.
fn unread(l: &Landing, how: Unread) -> String {
    let stands = last(l)["head"]["stands"].as_str().unwrap().to_owned();
    unread_standing(l, how, &stands)
}

/// [`unread`], with a head that says it `stands` so, where that is read.
fn unread_standing(l: &Landing, how: Unread, stands: &str) -> String {
    let mut entry: Value = last(l);
    let id = id(&entry);
    match how {
        Unread::Version4 => {
            entry["head"]["version"] = 4.into();
            entry["head"]["stands"] = stands.into();
            for seen in entry["seen"].as_array_mut().unwrap() {
                let seen = seen.as_object_mut().unwrap();
                seen.retain(|key, _| key == "repo" || key == "tip");
            }
        }
        Unread::MadeUpKind => {
            let change = &mut entry["rounds"][0]["changes"][0];
            assert!(change["kind"].is_string(), "{change}");
            change["kind"] = "made-up".into();
        }
        Unread::Torn => {
            let text = entry.to_string();
            std::fs::write(file_of(l, &id), &text[..20]).unwrap();
            return id;
        }
    }
    std::fs::write(file_of(l, &id), entry.to_string()).unwrap();
    id
}

fn killed(l: &Landing, args: &[&str], step: &str) {
    let dir = primary(l).parent().unwrap().join("hold-killed");
    let held = Paused::spawn(l.rwv(args), step, &dir);
    held.unwrap_or_else(|e| panic!("{e}")).kill();
}

/// Type the line the refusal gives for where the rwv that wrote it is gone.
#[track_caller]
fn dropped_as_said(l: &Landing, text: &str) -> String {
    let line = text.lines().map(str::trim);
    let mut lines = line.filter(|line| line.contains("abort --discard-unreadable-record"));
    let line = lines.next().unwrap_or_else(|| panic!("{text}"));
    let out = run_advised(line, primary(l));
    assert!(out.status.success(), "{line}: {}", said(&out));
    said(&out)
}

#[test]
fn an_ended_entry_that_cannot_be_read_is_in_nobodys_way() {
    for how in [Unread::Version4, Unread::MadeUpKind] {
        let l = Landing::new();
        run_ok(&l, &["land"]);
        let landed = unread(&l, how);
        let before = all(&l);
        let text = refused(&run(&l, &["undo", &landed]), "unreadable-log-entry");
        assert!(text.contains(&landed), "{how:?}: {text}");
        assert!(
            !text.contains("--discard-unreadable-record"),
            "{how:?}: {text}"
        );
        refused(&run(&l, &["undo"]), "nothing-to-undo");
        assert_same(&all(&l), &before, "after the refusals");
        let list = said(&run(&l, &["undo", "--list"]));
        assert!(
            list.contains("not readable") && list.contains(&landed),
            "{list}"
        );

        commit(&l.seat.join(APP), "more.txt", "more\n");
        run_ok(&l, &["land"]);
        run_ok(&l, &["undo"]);
        assert!(file_of(&l, &landed).exists(), "{how:?}");
    }
}

/// A killed undo leaves no operation behind, so nothing but its entry says that
/// it is not finished. A killed landing does, which holds the workspaces it is
/// in, and nothing else would tell the others.
#[test]
fn an_entry_of_a_killed_verb_that_cannot_be_read_refuses_every_verb_that_writes() {
    let hows = [Unread::Version4, Unread::MadeUpKind, Unread::Torn];
    for (how, is_undo) in hows.into_iter().flat_map(|how| [(how, true), (how, false)]) {
        let l = Landing::new();
        let other = seat_of(&l.w, "other");
        commit(&other.join(APP), "other.txt", "its own\n");
        match is_undo {
            true => {
                run_ok(&l, &["land"]);
                killed(&l, &["undo"], "undo-part-made");
            }
            false => killed(&l, &["land"], "store-refs"),
        }
        let left = unread(&l, how);
        let entry = std::fs::read(file_of(&l, &left)).unwrap();
        let before = all(&l);

        let in_other = |args: &[&str]| in_seat(&l, &other, args);
        let mut refusals: Vec<(&str, Output)> = vec![
            ("sync elsewhere", in_other(&["sync"])),
            ("land elsewhere", in_other(&["land"])),
            ("lock elsewhere", in_other(&["lock", "--commit"])),
            ("undo elsewhere", in_other(&["undo"])),
        ];
        if is_undo {
            refusals.push(("lock", at_primary(&l, &["lock", "--commit"])));
            refusals.push(("sync", run(&l, &["sync"])));
        } else {
            refusals.push(("land --continue", run(&l, &["land", "--continue"])));
            refusals.push(("abort", run(&l, &["abort"])));
        }
        let mut text = String::new();
        for (what, out) in &refusals {
            text = refused(out, &left);
            let says = text.contains("has to be ended with the rwv that wrote it");
            assert!(says, "{how:?}, {what}: {text}");
        }
        assert_same(&all(&l), &before, &format!("{how:?}, after the refusals"));
        assert_eq!(std::fs::read(file_of(&l, &left)).unwrap(), entry);

        dropped_as_said(&l, &text);
        assert!(!file_of(&l, &left).exists(), "{how:?}");
        if !is_undo {
            run_ok(&l, &["abort"]);
        }
        ok(&at_primary(&l, &["lock", "--commit"]));
        ok(&in_other(&["sync"]));
        ok(&in_other(&["land"]));
    }
}

#[test]
fn a_stop_whose_entry_cannot_be_read_holds_its_own_workspaces_and_has_a_way_out() {
    let l = conflicting().l;
    let other = seat_of(&l.w, "other");
    commit(&other.join(APP), "other.txt", "its own\n");
    let before = all(&l);
    assert!(!run(&l, &["sync"]).status.success());
    let stopped = unread(&l, Unread::Version4);
    ok(&in_seat(&l, &other, &["lock", "--commit"]));
    write(&l.seat.join(APP), "a.txt", "both\n");
    git(&l.seat.join(APP), &["add", "a.txt"]);
    refused(&run(&l, &["sync", "--continue"]), &stopped);
    let text = refused(&run(&l, &["abort"]), &stopped);

    dropped_as_said(&l, &text);
    run_ok(&l, &["abort"]);
    let but_other = |mut world: World| {
        world.retain(|thing, stands| !thing.contains("other") && !stands.contains("other"));
        world
    };
    assert_same(&but_other(all(&l)), &but_other(before), "aborted");
}

fn reached(dir: &Path, commit: &str) -> bool {
    let refs = git(dir, &["for-each-ref", "--contains", commit]);
    let refs: Vec<_> = refs.lines().filter(|r| !r.contains("refs/jj/")).collect();
    !refs.is_empty()
}

/// The landing rebased the seat's commit, and only its entry holds that commit
/// once the copy is gone from every branch.
#[test]
fn what_only_a_dropped_entry_held_is_a_restore_point_and_is_named() {
    for how in [Unread::Version4, Unread::Torn] {
        let l = Landing::new();
        commit(&l.app, "mine.txt", "main's own\n");
        ok(&at_primary(&l, &["lock", "--commit"]));
        let seat = l.seat.join(APP);
        let was = git(&seat, &["rev-parse", "HEAD"]);
        run_ok(&l, &["land"]);
        let killed = unread_standing(&l, how, "open");
        assert_ne!(
            git(&seat, &["rev-parse", "HEAD"]),
            was,
            "{how:?}: it was rebased"
        );
        git(&seat, &["reset", "-q", "--hard", "HEAD~1"]);
        git(&l.app, &["reset", "-q", "--hard", "HEAD~1"]);

        let text = refused(&at_primary(&l, &["lock", "--commit"]), &killed);
        let text = dropped_as_said(&l, &text);
        let refs = git(&l.app, &["for-each-ref", "refs/rwv/log/"]);
        assert!(!refs.contains(&killed), "{how:?}: {refs}");
        let held = text
            .lines()
            .find(|line| line.contains("what only that entry held"));
        let held = held.unwrap_or_else(|| panic!("{how:?}: {text}"));
        assert!(held.contains(APP), "{held}");
        let point = held.rsplit(' ').next().unwrap();
        let list = said(&at_primary(&l, &["restore-point", "list"]));
        assert!(list.contains(point), "{point}: {list}");
        assert!(reached(&l.app, &was), "{how:?}: {text}");
    }
}
