//! The alignment joint's state table names, in each state that lets some
//! verbs run, only verbs the CLI has.

use clap::CommandFactory;
use repoweave::cli::Cli;
use std::path::Path;

const PAGE: &str = "docs/explanation/joints/alignment.md";

fn names_a_verb(spelled: &str) -> bool {
    let mut command = Cli::command();
    for word in spelled.split_whitespace() {
        match command.find_subcommand(word) {
            Some(sub) => command = sub.clone(),
            None => return false,
        }
    }
    true
}

#[test]
fn the_states_that_let_verbs_run_name_only_verbs_the_cli_has() {
    let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(PAGE)).unwrap();
    let mut checked = 0;
    for row in text
        .lines()
        .filter(|line| line.starts_with("| unrecorded |") || line.starts_with("| detached |"))
    {
        let does = row.rsplit('|').nth(1).unwrap_or_default();
        let running = does
            .split(" run")
            .next()
            .unwrap_or_default()
            .rsplit(';')
            .next()
            .unwrap_or_default();
        for verb in running.split('`').skip(1).step_by(2) {
            assert!(
                names_a_verb(verb),
                "{PAGE}: `{verb}` is not a verb of the CLI: {row}"
            );
            checked += 1;
        }
    }
    assert!(
        checked >= 16,
        "{PAGE}: the state table's verb lists were not found"
    );
}
