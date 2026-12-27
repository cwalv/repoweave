//! The install hooks run from one place, behind one permit, and whose each lock
//! file is they go on from is asked once, where the permit is made. That the ask
//! guards the run is the types' job: `run_activate_hooks` takes a `HooksPermit`.

use crate::common;

use common::src_scan::{body_of, production_lines, SourceLine};

/// The file that must own both sites, and the predicate that must guard the
/// run.
const OWNER_FILE: &str = "activate.rs";
const GATE_FN: &str = "before_tools(";

/// The permit's mint, and the literal only it may write.
const MINT_FN: &str = "permit_hooks";
const PERMIT_LITERAL: &str = "HooksPermit { ";

/// The call form, not the declaration: `run_activate_hooks` is declared in
/// `integration_runner.rs` and that line must not count as a use. Matched
/// without the arguments, so a caller holding its inputs by reference or by
/// value is counted the same.
const HOOK_CALL: &str = "run_activate_hooks(";

fn production_lines_containing(needle: &str) -> Vec<SourceLine> {
    production_lines()
        .into_iter()
        .filter(|l| l.text.contains(needle))
        .collect()
}

fn hook_calls() -> Vec<SourceLine> {
    production_lines_containing(HOOK_CALL)
        .into_iter()
        .filter(|l| !l.text.contains(&format!("fn {HOOK_CALL}")))
        .collect()
}

/// Vacuity guard. Both needles are repo symbols, so a rename makes them stop
/// matching and every emptiness below would then be evidence of nothing.
#[test]
fn both_needles_still_match_the_source() {
    let hooks = hook_calls();
    assert!(
        !hooks.is_empty(),
        "`{HOOK_CALL}` matches no production line — the hook runner was \
         renamed or its call form changed, so the arity tests in this file \
         would pass on an empty scan. Re-derive the needle."
    );
    let gate = production_lines_containing(GATE_FN);
    assert!(
        gate.len() >= 2,
        "expected `{GATE_FN}` at a definition and a call, found {} line(s). \
         The gate was renamed or removed; this file pins nothing until the \
         needle is re-derived: {gate:#?}",
        gate.len()
    );
}

/// The hooks are run from one place, so there is one place for the question to
/// be asked.
#[test]
fn the_hooks_are_run_from_exactly_one_site() {
    let sites: Vec<String> = hook_calls()
        .iter()
        .map(|l| format!("{} {}", l.site(), l.text.trim()))
        .collect();

    assert_eq!(
        sites.len(),
        1,
        "the install hooks must run from exactly one site, because that site \
         is where the question is asked. A second caller is a second \
         answer, and the two can differ. Found: {sites:#?}"
    );
    assert!(
        sites[0].starts_with(OWNER_FILE),
        "and that site belongs in src/{OWNER_FILE}, beside the mode dispatch \
         it serves. Found: {sites:#?}"
    );
}

/// The question is asked once, inside the permit's mint — not per integration
/// inside the runner.
#[test]
fn whose_a_lock_is_is_asked_once_by_the_permit_mint() {
    let calls: Vec<SourceLine> = production_lines_containing(GATE_FN)
        .into_iter()
        .filter(|l| l.file == OWNER_FILE)
        .collect();

    let sites: Vec<String> = calls
        .iter()
        .map(|l| format!("{} {}", l.site(), l.text.trim()))
        .collect();
    assert_eq!(
        sites.len(),
        1,
        "the question must be asked once per run. Found: {sites:#?}"
    );

    let mint = body_of(&production_lines(), OWNER_FILE, MINT_FN);
    assert!(
        mint.iter()
            .any(|l| l.file == calls[0].file && l.line == calls[0].line),
        "the question must be asked by `{MINT_FN}`, so its answer is what decides \
         whether a permit exists. Found it at {sites:#?}"
    );
}

/// The permit is written in one place, the mint that asks the gate's
/// questions; a second construction is a run nobody gated.
#[test]
fn the_permit_is_constructed_only_by_its_mint() {
    let lines = production_lines();
    let constructions: Vec<&SourceLine> = lines
        .iter()
        .filter(|l| l.text.contains(PERMIT_LITERAL) && !l.text.contains("struct HooksPermit"))
        .collect();
    let mint = body_of(&lines, OWNER_FILE, MINT_FN);
    assert!(
        !mint.is_empty(),
        "`{MINT_FN}` has no body in src/{OWNER_FILE}; the mint was renamed or moved"
    );
    let sites: Vec<String> = constructions
        .iter()
        .map(|l| format!("{} {}", l.site(), l.text.trim()))
        .collect();
    assert_eq!(sites.len(), 1, "one construction of the permit: {sites:#?}");
    assert!(
        mint.iter()
            .any(|l| l.file == constructions[0].file && l.line == constructions[0].line),
        "the permit must be constructed inside `{MINT_FN}`: {sites:#?}"
    );
}
