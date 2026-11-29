//! Every place that lists the operations, the verbs that leave an op record
//! when they stop and that `--continue` and `rwv abort` end, names each one
//! `OpVerb` has. A verb added to `OpVerb` and left out of one of them is an
//! operation the operator is told nothing about there.

use repoweave::op_state::{verb_words, OpVerb};

const VERBS: [OpVerb; 7] = [
    OpVerb::Sync,
    OpVerb::Land,
    OpVerb::Pull,
    OpVerb::UpdateRemote,
    OpVerb::CherryPick,
    OpVerb::MemberMove,
    OpVerb::Adopt,
];

fn exhaustive(verb: OpVerb) {
    match verb {
        OpVerb::Sync
        | OpVerb::Land
        | OpVerb::Pull
        | OpVerb::UpdateRemote
        | OpVerb::CherryPick
        | OpVerb::MemberMove
        | OpVerb::Adopt => {}
    }
}

/// A file holding a list, where the list starts, and how it spells a verb.
type List = (&'static str, &'static str, fn(OpVerb) -> String);

fn read(path: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path))
        .unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The prose from `start` to the next sentence end, its line breaks and
/// doc-comment markers taken out.
fn sentence(text: &str, start: &str, path: &str) -> String {
    let at = text
        .find(start)
        .unwrap_or_else(|| panic!("{path} no longer holds {start:?}"));
    let from = &text[at..];
    let joined: String = from
        .lines()
        .map(|l| l.trim().trim_start_matches("///").trim())
        .collect::<Vec<_>>()
        .join(" ");
    let end = joined.find(". ").map_or(joined.len(), |i| i + 1);
    joined[..end].to_owned()
}

#[test]
fn every_operation_list_names_every_operation() {
    let lists: [List; 8] = [
        (
            "src/cli.rs",
            "A sync, landing, pull or update --remote",
            verb_words,
        ),
        (
            "docs/reference/cli.md",
            "Roll the operation in progress back to its starting states",
            verb_words,
        ),
        (
            "docs/reference/doctor-findings.md",
            "The finding names the verb that started it",
            |v| format!("`{v}`"),
        ),
        (
            "docs/explanation/joints/stops-and-abort.md",
            "## Operations",
            verb_words,
        ),
        (
            "docs/internals/op-state.md",
            "The on-disk records",
            verb_words,
        ),
        (
            "docs/reference/formats.md",
            "Written at the **initiating workspace**",
            verb_words,
        ),
        (
            "docs/reference/explain/templates/abort.md.tmpl",
            "Roll the operation in progress back",
            verb_words,
        ),
        (
            "docs/reference/templates/refusals.md.tmpl",
            "**Condition.** An operation (`rwv sync`",
            verb_words,
        ),
    ];
    let mut missing = Vec::new();
    for (path, start, needle) in lists {
        let said = sentence(&read(path), start, path);
        for verb in VERBS {
            exhaustive(verb);
            let token = match (verb, path) {
                (OpVerb::Land, "src/cli.rs") => "landing".to_owned(),
                _ => needle(verb),
            };
            if !said.contains(&token) {
                missing.push(format!("{path}: {token}: {said}"));
            }
        }
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}

/// The operations that keep a starting state of each repo they move, which
/// `starting-state-unfiled` lists: every operation but `adopt`, which moves
/// whole clones and puts them back by its own plan.
#[test]
fn the_starting_state_list_names_every_operation_that_keeps_one() {
    let path = "docs/reference/templates/refusals.md.tmpl";
    let said = sentence(
        &read(path),
        "**Condition.** An operation that moves repos",
        path,
    );
    for verb in VERBS {
        exhaustive(verb);
        let named = said.contains(&format!("`rwv {}`", verb_words(verb)));
        assert_eq!(named, verb != OpVerb::Adopt, "{path}: {verb:?}: {said}");
    }
}
