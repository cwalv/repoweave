//! What a removal of a workweave answers, beside what `judge` says of the same
//! removal: every difference a test meets is one [`ALLOWED`] or [`NO_LINE_YET`]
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
    Difference {
        of: "a branch",
        what: "leaves no more: a remote didn't answer",
        because: "It has landed here, as far as git can tell, and no last copy goes with it.",
        met_by: &["what_a_removal_takes_test::a_branch_stays_over_a_pin_and_goes_where_it_has_landed_here_though_its_remote_is_silent"],
    },
    Difference {
        of: "a branch",
        what: "leaves no more: a member's stays, for none does",
        because: "The project's branch goes with the last of its members', once each has landed here.",
        met_by: &["what_a_removal_takes_test::a_branch_stays_over_a_pin_and_goes_where_it_has_landed_here_though_its_remote_is_silent"],
    },
    Difference {
        of: "a record",
        what: "takes now, for no branch stays",
        because: "It goes with the branches, once each has landed here.",
        met_by: &["what_a_removal_takes_test::a_branch_stays_over_a_pin_and_goes_where_it_has_landed_here_though_its_remote_is_silent"],
    },
    Difference {
        of: "a branch",
        what: "takes now",
        because: "The branch of a checkout no list names is one like any other: landed, it goes.",
        met_by: &["what_a_removal_takes_test::a_checkout_off_the_list_goes_with_its_ignored_files_and_its_branch_is_named"],
    },
    Difference {
        of: "a branch",
        what: "names now: left, not landed",
        because: "As above: not landed, it stays and is named.",
        met_by: &["what_a_removal_takes_test::a_checkout_off_the_list_goes_with_its_ignored_files_and_its_branch_is_named"],
    },
    Difference {
        of: "a copy of a remote's branch",
        what: "goes without a line",
        because: "What a server has dropped stays here, for it may be the last hold on somebody's commits.",
        met_by: &["what_a_removal_takes_test::a_colleagues_branch_the_server_dropped_goes_from_the_clone_by_todays_prune_alone"],
    },
    Difference {
        of: "a checkout",
        what: "asks now: hidden edits",
        because: "An edit git is told not to look at is an edit.",
        met_by: &["what_a_removal_takes_test::an_edit_is_asked_about_and_kept_by_the_word_and_a_hidden_one_goes_unasked"],
    },
    Difference {
        of: "a checkout",
        what: "asks no more: edits, for they are rwv's",
        because: "What rwv generates is kept in a restore point and goes, whoever changed it.",
        met_by: &["what_a_removal_takes_test::rwvs_part_of_a_generated_file_is_kept_unasked_and_the_persons_part_asked_about"],
    },
    Difference {
        of: "a checkout",
        what: "names now: ignored files",
        because: "They go as with git, and the output says how many and names the first.",
        met_by: &["what_a_removal_takes_test::ignored_files_go_and_a_sparse_checkouts_missing_ones_are_no_change"],
    },
    Difference {
        of: "a checkout",
        what: "asks now: no repository",
        because: "What stands where nothing can be asked of it is unknown, and so a person's.",
        met_by: &["what_a_removal_takes_test::a_checkout_whose_link_to_its_clone_is_gone_is_refused_but_for_a_member_the_seat_alone_lists"],
    },
    Difference {
        of: "a checkout",
        what: "asks beforehand: locked",
        because: "The verb meets the lock only when the checkouts before it are gone.",
        met_by: &["what_a_removal_takes_test::a_locked_checkout_is_met_half_way_and_what_is_left_is_judged_as_it_stands"],
    },
    Difference {
        of: "a checkout",
        what: "asks now: locked",
        because: "A lock says the folder may only be away, whether the workweave is there or not.",
        met_by: &["what_a_removal_takes_test::a_missing_folder_is_refused_and_a_missing_workweave_goes_with_what_only_its_records_hold"],
    },
    Difference {
        of: "a checkout",
        what: "keeps now: what its record holds",
        because: "What only git's record holds of a folder that is gone is kept before the record goes.",
        met_by: &["what_a_removal_takes_test::a_missing_folder_is_refused_and_a_missing_workweave_goes_with_what_only_its_records_hold"],
    },
    Difference {
        of: "a checkout",
        what: "names now: the record of a missing folder",
        because: "It goes, and is named.",
        met_by: &["what_a_removal_takes_test::a_missing_folder_is_refused_and_a_missing_workweave_goes_with_what_only_its_records_hold"],
    },
    Difference {
        of: "a checkout",
        what: "keeps now: refs of its own",
        because: "Commits only a ref of this one checkout holds are kept before it goes.",
        met_by: &["what_a_removal_takes_test::a_commit_on_no_branch_is_asked_about_where_nothing_else_has_it"],
    },
    Difference {
        of: "a checkout",
        what: "asks no more: behind a link",
        because: "The link goes, named with where it led, and nothing behind it is touched.",
        met_by: &["what_a_removal_takes_test::a_link_in_a_checkouts_place_goes_and_what_it_leads_to_does_not"],
    },
    Difference {
        of: "a checkout",
        what: "names now: what is set up in a clone",
        because: "Hooks, config values and exclude lines of the person's go with a clone, named.",
        met_by: &["what_a_removal_takes_test::a_clone_in_a_checkouts_place_is_asked_about_only_where_somebody_worked_in_it"],
    },
    Difference {
        of: "a checkout",
        what: "names now: the other clone",
        because: "The clone a foreign checkout belongs to is named, asked about or not.",
        met_by: &["what_a_removal_takes_test::a_checkout_of_another_clone_goes_named_with_it_and_no_word_covers_what_is_in_it"],
    },
    Difference {
        of: "a checkout",
        what: "asks now: edits, of another clone",
        because: "rwv writes nothing in another's clone, so it can keep nothing there first, and no word covers it.",
        met_by: &["what_a_removal_takes_test::a_checkout_of_another_clone_goes_named_with_it_and_no_word_covers_what_is_in_it"],
    },
    Difference {
        of: "a checkout",
        what: "asks now: commits, of another clone",
        because: "As its edits.",
        met_by: &["what_a_removal_takes_test::a_checkout_of_another_clone_goes_named_with_it_and_no_word_covers_what_is_in_it"],
    },
    Difference {
        of: "a checkout",
        what: "unread: closed to its owner",
        because: "The verb opens such a folder before it reads it, and nothing opens one here.",
        met_by: &["what_a_removal_takes_test::a_folder_closed_to_its_owner_goes_and_one_of_another_user_or_a_root_is_refused_by_its_path"],
    },
    Difference {
        of: "an entry",
        what: "names now: a link",
        because: "The person's own link goes, named with where it led.",
        met_by: &["what_a_removal_takes_test::what_is_declared_at_the_root_goes_and_a_copy_only_as_it_was_made"],
    },
    Difference {
        of: "an entry",
        what: "names now: a declared entry",
        because: "What is declared disposable goes, counted.",
        met_by: &["what_a_removal_takes_test::what_is_declared_at_the_root_goes_and_a_copy_only_as_it_was_made"],
    },
    Difference {
        of: "an entry",
        what: "asks now: an undeclared entry, which is a clone",
        because: "A full clone beside the checkouts that no list names is nothing rwv put there.",
        met_by: &["what_a_removal_takes_test::a_clone_no_list_names_is_an_undeclared_entry_and_the_word_for_one_covers_what_is_in_it"],
    },
    Difference {
        of: "an entry",
        what: "names now: a repository inside",
        because: "The word for the entry covers it, so what only it holds is told before the word is given.",
        met_by: &["what_a_removal_takes_test::a_clone_no_list_names_is_an_undeclared_entry_and_the_word_for_one_covers_what_is_in_it"],
    },
    Difference {
        of: "a branch",
        what: "leaves now: a member's stays",
        because: "A member's branch stays that the verb doesn't look at, and only the project's names it.",
        met_by: &["what_a_removal_takes_test::a_checkout_off_the_list_goes_with_its_ignored_files_and_its_branch_is_named"],
    },
    Difference {
        of: "a record",
        what: "leaves now: its branch stays",
        because: "It stays with the project's branch.",
        met_by: &["what_a_removal_takes_test::a_checkout_off_the_list_goes_with_its_ignored_files_and_its_branch_is_named"],
    },
    Difference {
        of: "an entry",
        what: "asks now: a repository inside",
        because: "The verb sees a repository in a disposable folder only at the depth of a member.",
        met_by: &["what_a_removal_takes_test::what_is_declared_at_the_root_goes_and_a_copy_only_as_it_was_made"],
    },
];

/// Met in the tests named here and in no other: what the verb does first has no
/// line in the list of changes yet.
pub const NO_LINE_YET: &[Difference] = &[
    Difference {
        of: "a checkout",
        what: "asks now: a repository inside",
        because: "The branch moved from elsewhere and the files stand where it stood. The verb \
                  brings them along first; the list has no line for that yet.",
        met_by: &[
            "scenario_harness_test::a_workweave_delete_goes_on_over_a_submodule_holding_only_drift",
        ],
    },
    Difference {
        of: "a checkout",
        what: "asks now: edits",
        because: "As for the repository inside: its parent tells the same moved branch as an \
                  edit of its own.",
        met_by: &[
            "scenario_harness_test::a_workweave_delete_goes_on_over_a_submodule_holding_only_drift",
        ],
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
        if let (Some(why), Some(false)) = (event["unplanned"].as_str(), event["refused"].as_bool())
        {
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
                || NO_LINE_YET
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
    let named = ALLOWED.iter().chain(NO_LINE_YET);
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
