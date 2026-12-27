//! A line rwv prints for an operator to type runs in Command Prompt,
//! PowerShell and a POSIX shell alike.
//!
//! `rm`, `mkdir`, `del` and `rmdir` are not the same command in all three, so
//! rwv names the folder and what is true of it and prints no such line. One
//! command is one line: `&&` is not a separator PowerShell 5 reads.
//!
//! The scan reads the string literals of the production lines of `src/`.
//! Residue: a line put together from parts none of which holds the opening
//! the scan looks for is not seen.

use crate::common::src_scan::production_lines;

const NOT_PRINTED: &[&str] = &["rm", "mkdir", "rmdir", "del", "mv", "cp"];

fn literals(text: &str) -> Vec<String> {
    let text = text.replace("\\\"", "\u{1}");
    text.split('"')
        .skip(1)
        .step_by(2)
        .map(|part| part.replace('\u{1}', "\""))
        .collect()
}

#[test]
fn no_printed_line_begins_with_a_command_the_three_shells_do_not_share() {
    let mut found = Vec::new();
    for line in production_lines() {
        for literal in literals(&line.text) {
            for word in NOT_PRINTED {
                let openings = [
                    format!("`{word} "),
                    format!("\\n  {word} "),
                    format!("\\n{word} "),
                ];
                let begins = literal.starts_with(&format!("{word} ")) && literal.contains('{');
                if begins || openings.iter().any(|opening| literal.contains(opening)) {
                    found.push(format!("{}: {}", line.site(), line.text.trim()));
                }
            }
        }
    }
    assert!(
        found.is_empty(),
        "a printed line names the thing and stops: {found:#?}"
    );
}

#[test]
fn no_printed_line_joins_two_commands() {
    let mut found = Vec::new();
    for line in production_lines() {
        for literal in literals(&line.text) {
            let line_of = |text: &str| text.contains(" && ") || text.contains("; ");
            let is_a_line = literal.starts_with("git ") || literal.contains(" && git ");
            let joined = (is_a_line && line_of(&literal))
                || literal.split('`').skip(1).step_by(2).any(line_of);
            if joined {
                found.push(format!("{}: {}", line.site(), line.text.trim()));
            }
        }
    }
    assert!(found.is_empty(), "one line is one command: {found:#?}");
}
