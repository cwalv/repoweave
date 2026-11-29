//! A landing or sync whose target is a feature that records no `history`.
//!
//! Recording on the feature itself only makes that feature's own landing a
//! member change, and recording on the chain's root does not reach the
//! feature until it syncs. So the choices lead with `--history <h>` for one
//! run, name the root as the lasting fix, and say it does not unblock the run;
//! the value the root records replaces `<h>`; the member-change refusal that
//! follows a recording on the feature offers landing it before unsetting it;
//! and creating a feature under such a target says so. Each choice is run as
//! printed: `--history` lets the refused run through and records nothing, the
//! root's recording reaches the feature once the chain syncs it in, and each
//! link's recording reads its value, the member's own where a member was
//! judged.
//!
//! The chain is the primary on `main`, the seat `home` onto it, `E` onto
//! `home`, and `E1` and `E2` onto `E`.

use repoweave::diagnosis::State;
use repoweave::manifest::{History, Manifest, RepoPath};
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

    fn commit_project(&self, seat: &Path, file: &str) {
        let project = seat.join("projects").join(PROJECT);
        std::fs::write(project.join(file), file).unwrap();
        common::git_in(&project, &["add", file]);
        common::git_in(&project, &["commit", "-q", "-m", file]);
    }

    /// `E1` and `E2` onto `E`, each with a commit in the project repo where
    /// `project` is set, else in `lib`; `E1` lands first.
    fn two_landings(&self, e: &Path, project: bool) {
        self.create("E1", e);
        self.create("E2", e);
        for (seat, file) in [("E1", "one"), ("E2", "two")] {
            match project {
                true => self.commit_project(&self.seat(seat), file),
                false => self.commit(&self.seat(seat), file),
            }
        }
        common::cli::succeed(&["land"], &self.seat("E1"));
    }

    /// The `rwv.toml` the project repo of `seat` has committed.
    fn record(&self, seat: &Path) -> Manifest {
        let text = common::git_in(
            seat.join("projects").join(PROJECT),
            &["show", "HEAD:rwv.toml"],
        );
        Manifest::from_toml_str(&text).unwrap()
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

/// Runs every printed `rwv -C <dir> branch set-history ...` choice, `<h>`
/// read as `history`, and requires each to change something: a choice that
/// does nothing is never offered.
fn run_printed_recordings(text: &str, from: &Path, history: &str) -> usize {
    let mut ran = 0;
    for line in text.lines().map(str::trim) {
        let Some(rest) = line.strip_prefix("rwv ") else {
            continue;
        };
        if !rest.contains("branch set-history") {
            continue;
        }
        let rest = rest.replace("<h>", history);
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
    assert_eq!(run_printed_recordings(&text, &e, "linear"), 2, "{text}");
    for link in [&home, &e] {
        assert_eq!(
            entry_history(&c.record(link)),
            Some(History::Linear),
            "{}",
            link.display()
        );
    }
    common::cli::succeed(&["land"], &c.seat("E2"));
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

/// What `lib`'s own entry records, not what it inherits.
fn entry_history(manifest: &Manifest) -> Option<History> {
    manifest
        .get_entry(&RepoPath::new(LIB).unwrap())
        .unwrap()
        .history
}

/// The printed `rerun with --history <h>`, as the verb's own arguments.
fn one_run(text: &str, verb: &'static str, history: &'static str) -> Vec<&'static str> {
    assert!(text.contains("rerun with --history <h>"), "{text}");
    vec![verb, "--history", history]
}

#[test]
fn the_one_run_choice_run_as_printed_lands_into_the_unset_feature() {
    let c = Chain::new();
    let (_home, e) = c.home_and_e();
    c.two_landings(&e, false);
    let out = common::cli::run(&["land"], &c.seat("E2"));
    let text = refusal_text(&out, State::HistoryUnset);

    common::cli::succeed(&one_run(&text, "land", "linear"), &c.seat("E2"));

    assert_eq!(c.record(&e).history, None, "the run recorded nothing");
    assert_eq!(entry_history(&c.record(&e)), None);
}

#[test]
fn the_one_run_choice_run_as_printed_syncs_the_unset_feature() {
    let c = Chain::new();
    let (home, e) = c.home_and_e();
    c.commit(&home, "home");
    c.commit(&e, "mine");
    let out = common::cli::run(&["sync"], &e);
    let text = refusal_text(&out, State::HistoryUnset);

    common::cli::succeed(&one_run(&text, "sync", "linear"), &e);

    assert_eq!(c.record(&e).history, None, "the run recorded nothing");
}

/// Syncs `seat` from `home`. Where the root records only a member's history,
/// the sync's own project repo has none to compose by: it refuses naming the
/// root, and runs once that choice is run as printed and `home` syncs it in.
fn sync_taking_in_the_root(seat: &Path, home: &Path, needs_the_project: bool) {
    let out = common::cli::run(&["sync"], seat);
    if !needs_the_project {
        assert!(out.status.success(), "{}", common::cli::describe(&out));
        return;
    }
    let text = refusal_text(&out, State::HistoryUnset);
    assert!(
        !text.contains("--repo"),
        "the project repo is judged: {text}"
    );
    assert_eq!(run_printed_recordings(&text, seat, "linear"), 1, "{text}");
    common::cli::succeed(&["sync"], home);
    common::cli::succeed(&["sync"], seat);
}

/// The root's recording does not unblock the refused landing, which runs
/// with `--history` as the choice says; once the chain syncs the record in,
/// the next landing into the feature runs without it.
fn root_recording_lasts_once_the_chain_syncs_it_in(project: bool) {
    let c = Chain::new();
    let (home, e) = c.home_and_e();
    c.two_landings(&e, project);
    let out = common::cli::run(&["land"], &c.seat("E2"));
    let text = refusal_text(&out, State::HistoryUnset);
    assert_eq!(text.contains(&format!(" --repo {LIB}")), !project, "{text}");

    assert_eq!(run_printed_recordings(&text, &e, "linear"), 1, "{text}");

    let recorded = |m: Manifest| match project {
        true => m.history,
        false => entry_history(&m),
    };
    assert_eq!(recorded(c.record(c.primary())), Some(History::Linear));
    common::cli::refused(
        &common::cli::run(&["land"], &c.seat("E2")),
        State::HistoryUnset,
    );
    common::cli::succeed(&["land", "--history", "linear"], &c.seat("E2"));
    for seat in ["E1", "E2"] {
        common::cli::succeed(&["workweave", "delete", seat, "--project", PROJECT], &e);
    }
    common::cli::succeed(&["sync"], &home);
    sync_taking_in_the_root(&e, &home, !project);
    assert_eq!(recorded(c.record(&e)), Some(History::Linear));

    c.create("E3", &e);
    c.create("E4", &e);
    for (seat, file) in [("E3", "three"), ("E4", "four")] {
        match project {
            true => c.commit_project(&c.seat(seat), file),
            false => c.commit(&c.seat(seat), file),
        }
    }
    common::cli::succeed(&["land"], &c.seat("E3"));
    common::cli::succeed(&["land"], &c.seat("E4"));
}

#[test]
fn the_root_choice_run_as_printed_lasts_once_the_chain_syncs_it_in() {
    root_recording_lasts_once_the_chain_syncs_it_in(true);
}

#[test]
fn the_root_choice_for_a_member_run_as_printed_lasts_once_the_chain_syncs_it_in() {
    root_recording_lasts_once_the_chain_syncs_it_in(false);
}

#[test]
fn each_link_choice_run_as_printed_records_the_value_and_the_landing_runs() {
    let c = Chain::new();
    let (home, e) = c.home_and_e();
    common::cli::succeed(&["branch", "set-history", "linear"], c.primary());
    c.two_landings(&e, true);
    let out = common::cli::run(&["land"], &c.seat("E2"));
    let text = refusal_text(&out, State::HistoryUnset);
    assert!(
        !text.contains("--repo"),
        "the project repo is judged: {text}"
    );

    assert_eq!(run_printed_recordings(&text, &e, "linear"), 2, "{text}");

    for link in [&home, &e] {
        assert_eq!(
            c.record(link).history,
            Some(History::Linear),
            "{}",
            link.display()
        );
    }
    common::cli::succeed(&["land"], &c.seat("E2"));
}
