//! What somebody does to a clone once a removal has looked at all of it and before it
//! holds anything: the removal judges by what stands then.

use super::what_a_removal_takes_test::{Told, Weave, APP, LIB, PROJECT};
use crate::common;
use common::pause::Paused;
use std::path::Path;
use std::process::Command;

fn needs_pause() -> bool {
    if cfg!(feature = "test-pause") {
        return false;
    }
    common::report_skip("rwv is held at a point only in a test-pause build");
    true
}

/// How `removal` ends where `meanwhile` is done once it has looked and before it begins.
fn told_with(weave: &Weave, mut removal: Command, name: &str, meanwhile: impl FnOnce()) -> Told {
    let [at, asked] = ["held", "asked"].map(|of| weave.sb.root.join(format!("{of}-{name}")));
    removal.env("RWV_TEST_GIT_TRACE", &asked);
    let held = Paused::spawn(removal, "effect-1", &at).unwrap_or_else(|e| panic!("{name}: {e}"));
    let asked = std::fs::read_to_string(asked).unwrap();
    let has_looked = asked.lines().any(|line| line.ends_with(" refs/"));
    assert!(has_looked, "{name} is held before it looks:\n{asked}");
    meanwhile();
    Told::of(&held.release())
}

/// A removal of a branch that has landed in the clone of the app, by each verb.
fn removals(weave: &Weave, of: &str) -> Vec<(String, Command, String)> {
    let app = weave.clone_of(APP);
    let deleted = weave.seat(Box::leak(format!("{of}-deleted").into_boxed_str()));
    weave.commit_in(&deleted.at(APP), "one", "one\n");
    weave.rwv(&deleted.dir, &["land"]);
    let retired = weave.seat(Box::leak(format!("{of}-retired").into_boxed_str()));
    weave.commit_in(&retired.at(APP), "two", "two\n");
    let alone = format!("{of}-alone");
    weave.rwv(
        &weave.root,
        &["branch", "create", &alone, "--target", "main"],
    );
    weave.rwv(&weave.root, &["switch", "main"]);
    let ahead = ["commit-tree", "-p", "main", "-m", "alone", "main^{tree}"];
    let ahead = weave.git(&app, &ahead);
    weave.git(
        &app,
        &["update-ref", &format!("refs/heads/{alone}"), &ahead],
    );
    weave.git(&app, &["merge", "-q", "--ff-only", &ahead]);
    weave.rwv(&weave.root, &["lock", "--commit"]);
    let delete = ["workweave", "delete", deleted.name];
    vec![
        (
            "branch delete".to_owned(),
            weave.command(&weave.root, &["branch", "delete", &alone]),
            alone,
        ),
        (
            "workweave delete".to_owned(),
            weave.command(&weave.root, &delete),
            deleted.branch(),
        ),
        (
            "land --retire".to_owned(),
            weave.command(&retired.dir, &["land", "--retire"]),
            retired.branch(),
        ),
    ]
}

/// Each verb with its exit and the line that says why the app's branch stays.
fn why_each_stays(all: &[(String, String, Told)]) -> Vec<(&str, i32, String)> {
    let each = all.iter().map(|(verb, branch, told)| {
        let begins = format!("left: {APP} {branch}: ");
        let why = told
            .said
            .lines()
            .find_map(|line| line.strip_prefix(&begins));
        let why = why.map_or_else(|| told.said.clone(), str::to_owned);
        (verb.as_str(), told.exit, why)
    });
    each.collect()
}

fn tip_of(weave: &Weave, clone: &Path, branch: &str) -> Option<String> {
    let named = format!("refs/heads/{branch}");
    let out = weave
        .sb
        .git(clone, &["rev-parse", "-q", "--verify", &named]);
    let tip = String::from_utf8(out.stdout).unwrap().trim().to_owned();
    out.status.success().then_some(tip)
}

#[test]
fn a_branch_whose_target_goes_back_as_a_removal_begins_stays() {
    if needs_pause() {
        return;
    }
    let weave = Weave::new();
    let app = weave.clone_of(APP);
    let before = weave.git(&app, &["rev-parse", "main"]);
    let mut all = Vec::new();
    for (n, (verb, removal, branch)) in removals(&weave, "back").into_iter().enumerate() {
        let now = weave.git(&app, &["rev-parse", "main"]);
        let mut tip = None;
        let told = told_with(&weave, removal, &format!("back-{n}"), || {
            tip = tip_of(&weave, &app, &branch);
            weave.git(&app, &["reset", "-q", "--hard", &before]);
        });
        assert!(tip.is_some(), "{verb}");
        assert_eq!(tip_of(&weave, &app, &branch), tip, "{verb}: {}", told.said);
        all.push((verb.clone(), branch, told));
        if verb != "land --retire" {
            weave.git(&app, &["reset", "-q", "--hard", &now]);
        }
    }
    // The primary's lock still pins what the other two have.
    let expected = [
        ("branch delete", 3, "pinned".to_owned()),
        ("workweave delete", 3, "unlanded".to_owned()),
        ("land --retire", 3, "pinned".to_owned()),
    ];
    assert_eq!(why_each_stays(&all), expected);
}

#[test]
fn a_branch_somebody_checks_out_as_a_removal_begins_stays() {
    if needs_pause() {
        return;
    }
    let weave = Weave::new();
    let app = weave.clone_of(APP);
    for (n, (verb, removal, branch)) in removals(&weave, "out").into_iter().enumerate() {
        let elsewhere = weave.sb.root.join(format!("elsewhere-{n}"));
        let told = told_with(&weave, removal, &format!("out-{n}"), || {
            let at = elsewhere.to_str().unwrap();
            weave.git(&app, &["worktree", "add", "-q", "-f", at, &branch]);
        });
        let head = weave.git(&elsewhere, &["rev-parse", "HEAD"]);
        let tip = tip_of(&weave, &app, &branch);
        assert_eq!(tip, Some(head), "{verb}: {}", told.said);
        told.is(1, &[&format!("nothing was written: branch {branch} in ")]);
        let at = elsewhere.file_name().unwrap().to_str().unwrap();
        let mut said = told.said.lines();
        let is_named = said.any(|line| line.contains("is in use in ") && line.ends_with(at));
        assert!(is_named, "{verb}: {}", told.said);
    }
}

/// A checkout on no branch is the only one to have its commit once what else had it goes.
#[test]
fn a_commit_whose_other_holder_goes_as_a_delete_begins_is_not_lost() {
    if needs_pause() {
        return;
    }
    let weave = Weave::new();
    let lib = weave.clone_of(LIB);
    for (name, holder) in [
        ("tag", "refs/tags/has-it"),
        ("branch", "refs/heads/has-it"),
        ("copy", "refs/remotes/origin/has-it"),
    ] {
        let seat = weave.seat(name);
        weave.git(&seat.at(LIB), &["checkout", "-q", "--detach"]);
        let commit = weave.commit_in(&seat.at(LIB), name, "alone\n");
        weave.git(&lib, &["update-ref", holder, &commit]);
        let delete = weave.command(&weave.root, &["workweave", "delete", name]);
        let told = told_with(&weave, delete, name, || {
            weave.git(&lib, &["update-ref", "-d", holder]);
        });
        let named = weave.git(&lib, &["for-each-ref", "--contains", &commit]);
        let stands = seat.at(LIB).exists() && seat.at(PROJECT).exists();
        assert!(stands || !named.is_empty(), "{holder}: {}", told.said);
        assert!(told.said.contains(LIB), "{holder}: {}", told.said);
        if stands {
            told.is(1, &["detached with unpushed commits"]);
        }
    }
}
