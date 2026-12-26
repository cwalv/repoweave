//! What a removal of a workweave answers, beside what `judge` says of the same
//! removal: every difference a test meets is one [`ALLOWED`] or [`UNDECIDED`]
//! names, or [`RACED`] tells of its test, and every one named in the first two
//! is met by the test it names.

use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const VARIABLE: &str = "RWV_TEST_COMPARE";

/// Where set, what every test compared is left in this folder as well.
pub const INTO: &str = "RWV_COMPARED_INTO";

/// One way in which `judge` answers otherwise than the verb does.
#[derive(Debug)]
pub struct Difference {
    pub of: &'static str,
    pub what: &'static str,
    /// Why `judge` is right, or what is still to be decided.
    pub because: &'static str,
    /// The tests that meet it, by module and name.
    pub met_by: &'static [&'static str],
}

/// Met in any test.
pub const ALLOWED: &[Difference] = &[
    Difference {
        of: "a branch",
        what: "no longer stops everything: lands into it",
        because: "A branch others land into is left, named with them, and the rest goes.",
        met_by: &["dependent_choices_test::the_open_it_line_a_delete_refusal_prints_opens_the_dependent"],
    },
    Difference {
        of: "a branch",
        what: "no longer stops everything: a checkout is on it",
        because: "A branch another checkout is on is left, named with it, and the rest goes.",
        met_by: &["scenario_harness_test::a_raw_worktree_on_a_weave_branch_is_refused_and_its_printed_choices_run"],
    },
    Difference {
        of: "a branch",
        what: "leaves for another reason: not landed, not a member's stays",
        because: "The project's branch stays in both. It has not landed itself, which is said \
                  of it rather than that a member's stays.",
        met_by: &["scenario_harness_test::stack_transitive_is_green"],
    },
    Difference {
        of: "a checkout",
        what: "names now: a repository inside",
        because: "A repository inside a checkout that goes is named, asked about or not.",
        met_by: &["scenario_harness_test::an_untouched_submodule_store_lets_the_retire_offline"],
    },
    Difference {
        of: "a record",
        what: "goes without a line",
        because: "A removal takes the records of the branches it takes and no others, so that \
                  of a branch which exists nowhere stays.",
        met_by: &["scenario_harness_test::land_into_a_target_that_exists_nowhere_scenario"],
    },
];

/// Met in the tests named here and in no other, and no rule for them yet.
pub const UNDECIDED: &[Difference] = &[
    Difference {
        of: "a branch",
        what: "leaves no more: a member's stays",
        because: "The project's branch has landed and a member's of that name has not. The verb \
                  leaves both; `judge` leaves the member's and the record, and lets the \
                  project's go.",
        met_by: &[
            "scenario_harness_test::a_delete_leaving_an_unlanded_branch_exits_3_naming_each_survivor",
            "scenario_harness_test::a_raw_worktree_on_a_weave_branch_is_refused_and_its_printed_choices_run",
            "scenario_harness_test::j09_an_experiment_that_never_landed_is_thrown_away",
        ],
    },
    Difference {
        of: "a checkout",
        what: "asks now: a repository inside",
        because: "The branch moved from elsewhere and the files stand where it stood. The verb \
                  brings them along first; the list has no line for that yet.",
        met_by: &["scenario_harness_test::a_workweave_delete_goes_on_over_a_submodule_holding_only_drift"],
    },
    Difference {
        of: "a checkout",
        what: "asks now: edits",
        because: "As for the repository inside: its parent tells the same moved branch as an \
                  edit of its own.",
        met_by: &["scenario_harness_test::a_workweave_delete_goes_on_over_a_submodule_holding_only_drift"],
    },
];

/// The tests that let another run change the weave between the reading of one
/// removal and its end, and what that looks like. Which of it is met is a
/// matter of time.
pub const RACED: (&[&str], &[(&str, &str)]) = (
    &[
        "scenario_harness_test::a_drop_racing_a_create_keeps_the_created_branchs_record",
        "scenario_harness_test::records_written_at_once_on_one_machine_are_all_kept_and_drops_retry_against_the_winner",
        "scenario_harness_test::retiring_seats_fetch_one_at_a_time_under_the_store_claim_and_each_deletion_completes",
    ],
    &[
        ("a branch", "goes without a line"),
        ("a checkout", "goes without a line"),
        ("a record", "takes now"),
    ],
);

pub fn file_in(root: &Path) -> PathBuf {
    root.join("compared")
}

/// What is wrong with the lines `text`, those of one sandbox of `test`. `met`
/// gains the differences they tell.
pub fn faults(text: &str, test: &str, met: &mut BTreeSet<(String, String)>) -> Vec<String> {
    let mut faults = Vec::new();
    let mut count = std::collections::BTreeMap::<String, usize>::new();
    for line in text.lines() {
        let event: Value = serde_json::from_str(line).expect("each line is JSON");
        let name = event["event"].as_str().expect("each names its event");
        *count.entry(name.to_owned()).or_default() += 1;
        if let Some(why) = event["unplanned"].as_str() {
            faults.push(format!("a removal had no list of changes: {why}"));
        }
        for at in event["touched"].as_array().into_iter().flatten() {
            faults.push(format!("reading what it is judged by wrote {at}"));
        }
        for found in event["differences"].as_array().into_iter().flatten() {
            let told = |key: &str| found[key].as_str().unwrap_or_default().to_owned();
            let (of, what) = (told("of"), told("what"));
            let is_it = |known: &&Difference| known.of == of && known.what == what;
            let is_named = ALLOWED.iter().any(|known| is_it(&known))
                || UNDECIDED
                    .iter()
                    .any(|known| is_it(&known) && known.met_by.contains(&test))
                || RACED.0.contains(&test) && RACED.1.contains(&(of.as_str(), what.as_str()));
            if !is_named {
                let (thing, verdict) = (told("thing"), told("verdict"));
                faults.push(format!(
                    "a difference nobody named: {of}: {what}\n  {thing}\n  judge: {verdict}\n  \
                     the verb: {}",
                    event["why"].as_str().unwrap_or("went through")
                ));
            }
            met.insert((of, what));
        }
    }
    let count = |name: &str| count.get(name).copied().unwrap_or_default();
    if count("removes") > count("begins") {
        faults.push(format!(
            "{} workweaves were to be removed and {} removals compared",
            count("removes"),
            count("begins")
        ));
    }
    if count("compared") != count("ended") {
        faults.push(format!(
            "{} removals ended and {} say how they compare",
            count("ended"),
            count("compared")
        ));
    }
    let named = ALLOWED.iter().chain(UNDECIDED);
    for known in named.filter(|known| known.met_by.contains(&test)) {
        if !met.contains(&(known.of.to_owned(), known.what.to_owned())) {
            faults.push(format!(
                "a line out of date: this test no longer meets \"{}: {}\"",
                known.of, known.what
            ));
        }
    }
    faults
}

/// Judge what the removals of one sandbox left there, when its test is done.
pub fn check(root: &Path) {
    static MET: Mutex<BTreeSet<(String, String)>> = Mutex::new(BTreeSet::new());
    let thread = std::thread::current();
    let test = thread.name().unwrap_or("test");
    let text = std::fs::read_to_string(file_in(root)).unwrap_or_default();
    if let Some(into) = std::env::var_os(INTO).filter(|_| !text.is_empty()) {
        let name = root.file_name().unwrap().to_string_lossy();
        let name = format!("{}.{name}", test.replace("::", "."));
        std::fs::write(PathBuf::from(into).join(name), &text).unwrap();
    }
    let faults = faults(&text, test, &mut MET.lock().unwrap());
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}
