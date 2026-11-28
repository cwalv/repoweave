//! A landing or sync whose target is a feature that records no `history`.
//!
//! Recording on the feature itself only makes that feature's own landing a
//! member change, and recording on the chain's root does not reach the
//! feature until it syncs. So the choices lead with `--history <h>` for one
//! run, name the root as the lasting fix, and say it does not unblock the run;
//! the value the root records replaces `<h>`; the member-change refusal that
//! follows a recording on the feature offers landing it before unsetting it;
//! and creating a feature under such a target says so.
//!
//! The chain is the primary on `main`, the seat `home` onto it, `E` onto
//! `home`, and `E1` and `E2` onto `E`.

use repoweave::diagnosis::State;
use std::path::{Path, PathBuf};

use crate::common;

const PROJECT: &str = "p";
const LIB: &str = "github/o/lib";

struct Chain {
    w: common::PushWorkspace,
}

impl Chain {
    fn new() -> Self {
        Self {
            w: common::build_workspace(PROJECT, &[(LIB, "owned")]),
        }
    }

    fn primary(&self) -> &Path {
        &self.w.workspace
    }

    fn seat(&self, name: &str) -> PathBuf {
        self.primary()
            .parent()
            .unwrap()
            .join(".workweaves")
            .join(format!("{PROJECT}--{name}"))
    }

    fn create(&self, name: &str, from: &Path) -> String {
        let out = common::cli::succeed(&["workweave", "create", "--project", PROJECT, name], from);
        common::cli::describe(&out)
    }

    fn commit(&self, seat: &Path, file: &str) {
        let lib = seat.join(LIB);
        std::fs::write(lib.join(file), file).unwrap();
        common::git_in(&lib, &["add", file]);
        common::git_in(&lib, &["commit", "-q", "-m", file]);
    }

    fn home_and_e(&self) -> (PathBuf, PathBuf) {
        self.create("home", self.primary());
        let home = self.seat("home");
        self.create("E", &home);
        (home, self.seat("E"))
    }
}

fn refusal_text(out: &std::process::Output, state: State) -> String {
    common::cli::refused(out, state)
}

#[test]
fn landing_into_an_unset_feature_leads_with_history_for_one_run_and_names_the_root() {
    let c = Chain::new();
    let (_home, e) = c.home_and_e();
    c.create("E1", &e);
    c.create("E2", &e);
    c.commit(&c.seat("E1"), "one");
    c.commit(&c.seat("E2"), "two");
    common::cli::succeed(&["land"], &c.seat("E1"));

    let out = common::cli::run(&["land"], &c.seat("E2"));
    let text = refusal_text(&out, State::HistoryUnset);

    let rerun = text.find("rerun with --history <h>").expect(&text);
    let root = text
        .find(&format!(
            "rwv -C {} branch set-history <h>",
            repoweave::path_spelling::command_word(c.primary())
        ))
        .expect(&text);
    assert!(rerun < root, "{text}");
    assert!(text.contains("does not unblock this run"), "{text}");
    assert!(
        !text.contains(&format!(
            "rwv -C {}",
            repoweave::path_spelling::command_word(&e)
        )),
        "no choice records on the feature: {text}"
    );
}

/// Runs every printed `rwv -C <dir> branch set-history ...` choice and
/// requires each to change something: a choice that does nothing is never
/// offered.
fn run_printed_recordings(text: &str, from: &Path) -> usize {
    let mut ran = 0;
    for line in text.lines().map(str::trim) {
        let Some(rest) = line.strip_prefix("rwv ") else {
            continue;
        };
        if !rest.contains("branch set-history") {
            continue;
        }
        let args: Vec<&str> = rest.split_whitespace().collect();
        let out = common::cli::succeed(&args, from);
        let said = common::cli::describe(&out);
        assert!(!said.contains("nothing to change"), "{line}: {said}");
        ran += 1;
    }
    ran
}

#[test]
fn a_root_that_records_a_value_gets_it_recorded_on_each_unset_link_root_side_first() {
    let c = Chain::new();
    let (home, e) = c.home_and_e();
    c.create("E1", &e);
    c.create("E2", &e);
    common::cli::succeed(&["branch", "set-history", "linear"], c.primary());
    c.commit(&c.seat("E1"), "one");
    c.commit(&c.seat("E2"), "two");
    common::cli::succeed(&["land"], &c.seat("E1"));

    let out = common::cli::run(&["land"], &c.seat("E2"));
    let text = refusal_text(&out, State::HistoryUnset);

    assert!(text.contains("rerun with --history linear"), "{text}");
    let at_home = text
        .find(&format!(
            "rwv -C {} branch set-history linear",
            repoweave::path_spelling::command_word(&home)
        ))
        .expect(&text);
    let at_e = text
        .find(&format!(
            "rwv -C {} branch set-history linear",
            repoweave::path_spelling::command_word(&e)
        ))
        .expect(&text);
    assert!(at_home < at_e, "{text}");
    assert!(
        !text.contains(&format!(
            "rwv -C {}",
            repoweave::path_spelling::command_word(c.primary())
        )),
        "the root already records it: {text}"
    );
    assert!(!text.contains("<h>"), "{text}");
    assert_eq!(run_printed_recordings(&text, &e), 2, "{text}");
}

#[test]
fn a_chain_whose_root_records_nothing_gets_it_recorded_on_the_root() {
    let c = Chain::new();
    let (_home, e) = c.home_and_e();
    c.create("E1", &e);
    c.create("E2", &e);
    c.commit(&c.seat("E1"), "one");
    c.commit(&c.seat("E2"), "two");
    common::cli::succeed(&["land"], &c.seat("E1"));

    let out = common::cli::run(&["land"], &c.seat("E2"));
    let text = refusal_text(&out, State::HistoryUnset);

    assert!(
        text.contains(&format!(
            "rwv -C {} branch set-history <h>",
            repoweave::path_spelling::command_word(c.primary())
        )),
        "{text}"
    );
    assert!(!text.contains("each link"), "{text}");
}

#[test]
fn syncing_an_unset_feature_refuses_with_the_same_choices() {
    let c = Chain::new();
    let (home, e) = c.home_and_e();
    c.commit(&home, "home");
    c.commit(&e, "mine");

    let out = common::cli::run(&["sync"], &e);
    let text = refusal_text(&out, State::HistoryUnset);

    assert!(text.contains("rerun with --history <h>"), "{text}");
    assert!(
        text.contains(&format!(
            "rwv -C {} branch set-history <h>",
            repoweave::path_spelling::command_word(c.primary())
        )),
        "{text}"
    );
    assert!(text.contains("does not unblock this run"), "{text}");
}

#[test]
fn the_member_change_that_follows_a_recording_on_the_feature_offers_landing_it_first() {
    let c = Chain::new();
    let (home, e) = c.home_and_e();
    common::cli::succeed(&["branch", "set-history", "linear"], &e);
    c.commit(&e, "mine");

    let out = common::cli::run(&["land"], &e);
    let text = refusal_text(&out, State::TargetMemberChanges);

    let landing = text.find("--allow-member-change").expect(&text);
    let unset = text.find("set-history --unset").expect(&text);
    assert!(landing < unset, "{text}");
    drop(home);
}

#[test]
fn creating_a_feature_under_an_unset_feature_says_the_chain_records_no_history() {
    let c = Chain::new();
    c.create("home", c.primary());
    let home = c.seat("home");

    let out = c.create("E", &home);

    assert!(
        out.contains("target-recorded: p--home records no history"),
        "{out}"
    );
    assert!(out.contains("main records none"), "{out}");
}

#[test]
fn creating_a_feature_under_a_feature_that_records_history_says_nothing_of_it() {
    let c = Chain::new();
    c.create("home", c.primary());
    let home = c.seat("home");
    common::cli::succeed(&["branch", "set-history", "linear"], &home);

    let out = c.create("E", &home);

    assert!(out.contains("target-recorded: p--E lands"), "{out}");
    assert!(!out.contains("records no history"), "{out}");
}

#[test]
fn the_advisory_under_a_root_that_records_a_value_names_the_links_not_the_root() {
    let c = Chain::new();
    c.create("home", c.primary());
    common::cli::succeed(&["branch", "set-history", "linear"], c.primary());

    let out = c.create("E", &c.seat("home"));

    assert!(
        out.contains("main records linear: record it on each link of the chain"),
        "{out}"
    );
}
