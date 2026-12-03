//! Holds the formal model in `model/` to the code it models. Each bracketed
//! operation's table there names the test pause points its steps pass; once
//! the code passes any of them, it must pass exactly those, so a step added,
//! renamed or dropped on either side reddens here, in every gate, rather
//! than in the release tier's model run.
//!
//! The code's points are read from `src/` as the string literal a
//! `test_pause::point` call is handed, or the literal stem of a
//! `format!` handed to one. A point spelled any other way is not seen.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use rwv_model::tables::{self, Operation, Pause};

/// Points the model's tables name that code outside those operations
/// already passes, each with the operation whose table names it.
const TAKEN_BY_OTHER_CODE: &[(&str, Operation)] = &[];

fn code_points(corpus: &BTreeMap<String, String>) -> BTreeSet<String> {
    let literal = regex::Regex::new(r#"test_pause::point\(\s*"([^"]+)""#).unwrap();
    let stem = regex::Regex::new(r#"test_pause::point\(\s*&format!\(\s*"([^"{]+)\{"#).unwrap();
    let mut out = BTreeSet::new();
    for text in corpus.values() {
        for c in literal.captures_iter(text) {
            out.insert(c[1].to_owned());
        }
        for c in stem.captures_iter(text) {
            out.insert(c[1].to_owned());
        }
    }
    out
}

fn src_corpus() -> BTreeMap<String, String> {
    fn walk(dir: &Path, out: &mut BTreeMap<String, String>) {
        for entry in std::fs::read_dir(dir).expect("src/ is readable").flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).expect("a source file reads");
                out.insert(path.display().to_string(), text);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut out);
    out
}

fn pause_name(p: Pause) -> Option<&'static str> {
    match p {
        Pause::At(n) | Pause::PerFile(n) => Some(n),
        Pause::None => None,
    }
}

/// Every disagreement between the model's tables and the points the code
/// passes: an operation the code has started on passes exactly its table's
/// points, and one it has not passes none of them but the listed ones.
fn disagreements(code: &BTreeSet<String>, taken_by_other: &[(&str, Operation)]) -> Vec<String> {
    let mut out = Vec::new();
    for (name, op) in taken_by_other {
        if !code.contains(*name) {
            out.push(format!(
                "{name} is listed as taken by other code, which no longer passes it"
            ));
        }
        if !tables::pauses(*op)
            .iter()
            .any(|p| pause_name(*p) == Some(name))
        {
            out.push(format!(
                "{name} is listed for {op:?}, whose table does not name it"
            ));
        }
    }
    for op in Operation::ALL {
        let names: BTreeSet<&str> = tables::pauses(op)
            .into_iter()
            .filter_map(pause_name)
            .collect();
        let taken: BTreeSet<&str> = taken_by_other
            .iter()
            .filter(|(_, o)| *o == op)
            .map(|(n, _)| *n)
            .collect();
        let passed: BTreeSet<&str> = names
            .iter()
            .copied()
            .filter(|n| code.contains(*n))
            .collect();
        let started = passed.iter().any(|n| !taken.contains(n));
        if started && passed != names {
            out.push(format!(
                "{op:?}: the code passes {passed:?}; the model's table names {names:?}"
            ));
        }
    }
    out
}

#[test]
fn the_code_passes_exactly_the_pause_points_of_each_operation_it_has_started() {
    let code = code_points(&src_corpus());
    assert!(
        code.len() > 40,
        "read {} pause points from src/; the scan is pointed at the wrong tree or spelling",
        code.len()
    );
    let wrong = disagreements(&code, TAKEN_BY_OTHER_CODE);
    assert!(wrong.is_empty(), "{wrong:#?}");
}

fn corpus_of(points: &[&str]) -> BTreeMap<String, String> {
    let text: String = points
        .iter()
        .map(|p| format!("crate::test_pause::point(\"{p}\");\n"))
        .collect();
    BTreeMap::from([("src/x.rs".to_owned(), text)])
}

#[test]
fn an_operation_whose_code_passes_some_of_its_tables_points_disagrees() {
    let wrong = disagreements(
        &code_points(&corpus_of(&["bringup-marked", "bringup-files"])),
        &[],
    );
    assert_eq!(wrong.len(), 1, "{wrong:#?}");
    assert!(wrong[0].starts_with("BringUp:"), "{wrong:#?}");
}

#[test]
fn an_operation_whose_code_passes_all_of_its_tables_points_agrees() {
    let mut points: Vec<&str> = tables::pauses(Operation::Carry)
        .into_iter()
        .filter_map(pause_name)
        .filter(|n| *n != "carry-file-")
        .collect();
    let mut corpus = corpus_of(&points);
    corpus.insert(
        "src/y.rs".to_owned(),
        "crate::test_pause::point(&format!(\"carry-file-{k}\"));".to_owned(),
    );
    assert_eq!(
        disagreements(&code_points(&corpus), &[]),
        Vec::<String>::new()
    );
    points.retain(|p| *p != "carry-writing");
    assert_eq!(
        disagreements(&code_points(&corpus_of(&points)), &[]).len(),
        1
    );
}

#[test]
fn a_listed_point_the_code_no_longer_passes_disagrees() {
    let wrong = disagreements(
        &code_points(&corpus_of(&[])),
        &[("carry-writing", Operation::Carry)],
    );
    assert_eq!(wrong.len(), 1, "{wrong:#?}");
    assert!(wrong[0].contains("no longer passes"), "{wrong:#?}");
}

#[test]
fn the_models_explorers_run_every_step_of_their_tables() {
    use rwv_model::bracket::{self, Op};
    for op in Op::ALL {
        let table: BTreeSet<&str> = tables::steps(op.operation())
            .iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(bracket::steps_run(op), table, "{op:?}");
    }
    for op in [
        rwv_model::checkouts::Op::Create,
        rwv_model::checkouts::Op::Remove,
    ] {
        let table: BTreeSet<&str> = tables::steps(op.operation())
            .iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(rwv_model::checkouts::steps_run(op), table, "{op:?}");
    }
    let carry = rwv_model::carry::steps_run();
    for op in [Operation::Carry, Operation::RestoreBackup] {
        for st in tables::steps(op) {
            let walk_away_renames = op == Operation::RestoreBackup && st.name == "N";
            assert_eq!(
                carry.contains(&(op, st.name)),
                st.name != "C5v" && !walk_away_renames,
                "{op:?} {}",
                st.name
            );
        }
    }
    let restore_table: BTreeSet<&str> = tables::steps(Operation::RestoreBackup)
        .iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(rwv_model::restore::steps_run(), restore_table);
    use rwv_model::integrate;
    for op in [
        integrate::Op::Replay,
        integrate::Op::Merge,
        integrate::Op::Copy,
    ] {
        let run = integrate::steps_run(op);
        for o in [op.operation(), Operation::Resume, Operation::Restore] {
            for st in tables::steps(o) {
                assert!(run.contains(&(o, st.name)), "{o:?} {}", st.name);
            }
        }
    }
    let explored: Vec<Operation> = Operation::ALL
        .into_iter()
        .filter(|o| o.explored())
        .collect();
    assert_eq!(explored.len(), 16, "{explored:?}");
}

#[test]
fn the_linked_write_explorer_runs_every_step_of_the_create_and_remove_tables() {
    let run = rwv_model::linked::steps_run();
    for op in [Operation::CreateCheckout, Operation::RemoveCheckout] {
        let table: BTreeSet<(Operation, &str)> =
            tables::steps(op).iter().map(|s| (op, s.name)).collect();
        let ran: BTreeSet<(Operation, &str)> =
            run.iter().filter(|(o, _)| *o == op).copied().collect();
        assert_eq!(ran, table, "{op:?}");
    }
}

/// The rule `rwv-model recovers` explores, for a verb outside any
/// operation meeting a keyless interrupted write, is the code's.
#[test]
fn the_code_finishes_exactly_the_keyless_writes_the_recovers_model_does() {
    use repoweave::vcs::{recovers_keyless, Operation as Code};
    use rwv_model::recovers::{finishes, Caller, Kind, Mutants};
    let code = |k: Kind| match k {
        Kind::BringUp => Code::BringUp,
        Kind::Advance => Code::Advance,
        Kind::Switch => Code::Switch,
        Kind::Detach => Code::Detach,
        Kind::Commit => Code::Commit,
    };
    for interrupted in Kind::ALL {
        for writing in Kind::ALL {
            let caller = Caller {
                op: None,
                kind: writing,
                wrong_verb: false,
            };
            assert_eq!(
                recovers_keyless(code(interrupted), code(writing)),
                finishes(None, interrupted, caller, &Mutants::default()),
                "{interrupted:?} met by a {writing:?} outside any operation"
            );
        }
    }
}

/// The explorer of `rwv doctor --migrate` names the pause points each of its
/// shapes passes between its steps; the code passes exactly those, so a
/// write added to an arm, or a point renamed, reddens here.
#[test]
fn the_migrate_pause_points_are_the_ones_the_explorers_shapes_name() {
    use rwv_model::migrate::Shape;
    let code = code_points(&src_corpus());
    let in_code: BTreeSet<&str> = code
        .iter()
        .map(String::as_str)
        .filter(|point| point.starts_with("migrate:"))
        .collect();
    let in_model: BTreeSet<&str> = Shape::ALL
        .iter()
        .flat_map(|shape| shape.pauses().iter().copied())
        .collect();
    assert_eq!(in_code, in_model);
    for shape in Shape::ALL {
        assert!(
            shape.pauses().len() <= shape.steps().len(),
            "{shape:?} passes a pause point between no two of its steps"
        );
    }
}
