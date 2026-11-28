//! The step tables of every bracketed operation: each step's name and the
//! test pause point that follows it. The explorers label their transitions
//! with these names, and the repoweave suite compares the pause points with
//! the ones its code passes.

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Operation {
    BringUp,
    Advance,
    Rewritten,
    Switch,
    Detach,
    SetAside,
    Carry,
    Commit,
    Replay,
    Merge,
    Copy,
    Resume,
    Restore,
    RestoreBackup,
    CreateCheckout,
    RemoveCheckout,
}

impl Operation {
    pub const ALL: [Operation; 16] = [
        Operation::BringUp,
        Operation::Advance,
        Operation::Rewritten,
        Operation::Switch,
        Operation::Detach,
        Operation::SetAside,
        Operation::Carry,
        Operation::Commit,
        Operation::Replay,
        Operation::Merge,
        Operation::Copy,
        Operation::Resume,
        Operation::Restore,
        Operation::RestoreBackup,
        Operation::CreateCheckout,
        Operation::RemoveCheckout,
    ];

    /// Whether an explorer in this package drives the operation's steps,
    /// kills and recovery, rather than only naming them.
    pub fn explored(self) -> bool {
        match self {
            Operation::BringUp
            | Operation::Advance
            | Operation::Rewritten
            | Operation::Switch
            | Operation::Detach
            | Operation::SetAside
            | Operation::Carry
            | Operation::Commit
            | Operation::RestoreBackup
            | Operation::CreateCheckout
            | Operation::RemoveCheckout
            | Operation::Replay
            | Operation::Merge
            | Operation::Copy
            | Operation::Resume
            | Operation::Restore => true,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pause {
    None,
    At(&'static str),
    /// One point per file the step writes: the name with the file's ordinal
    /// appended.
    PerFile(&'static str),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Step {
    pub name: &'static str,
    pub pause: Pause,
}

const fn at(name: &'static str, pause: &'static str) -> Step {
    Step {
        name,
        pause: Pause::At(pause),
    }
}

const fn unpaused(name: &'static str) -> Step {
    Step {
        name,
        pause: Pause::None,
    }
}

const RESULT_UNMARK: [Step; 2] = [unpaused("R"), unpaused("U")];

const BRING_UP: &[Step] = &[
    at("M", "bringup-marked"),
    at("U1", "bringup-files"),
    at("U2", "bringup-index"),
    at("U3", "bringup-recorded"),
    RESULT_UNMARK[0],
    RESULT_UNMARK[1],
];
const ADVANCE: &[Step] = &[
    at("M", "advance-marked"),
    at("A1", "advance-moved"),
    RESULT_UNMARK[0],
    RESULT_UNMARK[1],
];
const SWITCH: &[Step] = &[
    at("M", "switch-marked"),
    at("W1", "switch-moved"),
    RESULT_UNMARK[0],
    RESULT_UNMARK[1],
];
const REWRITTEN: &[Step] = &[
    at("M", "rewritten-marked"),
    at("W1", "rewritten-moved"),
    RESULT_UNMARK[0],
    RESULT_UNMARK[1],
];
const DETACH: &[Step] = &[
    at("M", "detach-marked"),
    at("W1", "detach-moved"),
    RESULT_UNMARK[0],
    RESULT_UNMARK[1],
];
const SET_ASIDE: &[Step] = &[
    at("S0", "setaside-backup"),
    at("M", "setaside-marked"),
    at("A1", "setaside-taken-out"),
    at("A2", "setaside-moved"),
    at("A3", "setaside-recorded"),
    RESULT_UNMARK[0],
    RESULT_UNMARK[1],
];
const CARRY: &[Step] = &[
    unpaused("C0"),
    at("C1", "carry-backup"),
    at("C2", "carry-marked"),
    at("C3", "carry-set-back"),
    at("C4", "carry-writing"),
    Step {
        name: "C5",
        pause: Pause::PerFile("carry-file-"),
    },
    unpaused("C5v"),
    at("C6", "carry-index-written"),
    at("C7", "carry-written"),
    at("C8a", "carry-attaching"),
    at("C8b", "carry-attached"),
    at("C9", "carry-result-recorded"),
    at("C10", "carry-unmarked"),
];
const COMMIT: &[Step] = &[
    at("M", "commit-marked"),
    at("C1", "commit-made"),
    RESULT_UNMARK[0],
    RESULT_UNMARK[1],
];
const INTEGRATE: &[Step] = &[
    at("M", "integrate-marked"),
    at("I1", "integrate-ran"),
    at("R", "integrate-recorded"),
    unpaused("U"),
];
const RESUME: &[Step] = &[
    at("M", "resume-marked"),
    at("R1", "resume-ran"),
    RESULT_UNMARK[0],
    RESULT_UNMARK[1],
];
const RESTORE: &[Step] = &[
    at("K", "restore-backup"),
    at("M", "restore-marked"),
    at("W1", "restore-files"),
    at("W2", "restore-head"),
    RESULT_UNMARK[0],
    RESULT_UNMARK[1],
];
const RESTORE_BACKUP: &[Step] = &[
    at("K", "restorebackup-kept"),
    at("M", "restorebackup-marked"),
    at("W1", "restorebackup-files"),
    at("W2", "restorebackup-index"),
    at("N", "restorebackup-renamed"),
    at("W3", "restorebackup-head"),
    at("R", "restorebackup-recorded"),
    unpaused("U"),
];
const CREATE_CHECKOUT: &[Step] = &[
    at("M", "create-marked"),
    at("W1", "create-added"),
    RESULT_UNMARK[0],
    RESULT_UNMARK[1],
];
const REMOVE_CHECKOUT: &[Step] = &[
    at("K", "remove-kept"),
    at("M", "remove-marked"),
    at("W1", "remove-deleted"),
    RESULT_UNMARK[0],
    RESULT_UNMARK[1],
];

/// The pause point `recover` passes after it records in the marker it has
/// taken over that recovery is under way.
pub const RECOVER_MARKED: &str = "recover-marked";

pub fn steps(op: Operation) -> &'static [Step] {
    match op {
        Operation::BringUp => BRING_UP,
        Operation::Advance => ADVANCE,
        Operation::Rewritten => REWRITTEN,
        Operation::Switch => SWITCH,
        Operation::Detach => DETACH,
        Operation::SetAside => SET_ASIDE,
        Operation::Carry => CARRY,
        Operation::Commit => COMMIT,
        Operation::Replay | Operation::Merge | Operation::Copy => INTEGRATE,
        Operation::Resume => RESUME,
        Operation::Restore => RESTORE,
        Operation::RestoreBackup => RESTORE_BACKUP,
        Operation::CreateCheckout => CREATE_CHECKOUT,
        Operation::RemoveCheckout => REMOVE_CHECKOUT,
    }
}

pub fn step(op: Operation, name: &str) -> &'static Step {
    steps(op)
        .iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("{op:?} has no step {name}"))
}

/// Every pause point an operation's table names, `PerFile` ones by their
/// stem.
pub fn pauses(op: Operation) -> Vec<Pause> {
    steps(op)
        .iter()
        .map(|s| s.pause)
        .filter(|p| *p != Pause::None)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn no_two_operations_of_different_tables_share_a_pause_point() {
        let mut owner: BTreeMap<&str, *const Step> = BTreeMap::new();
        for op in Operation::ALL {
            for p in pauses(op) {
                let name = match p {
                    Pause::At(n) | Pause::PerFile(n) => n,
                    Pause::None => unreachable!(),
                };
                let table = steps(op).as_ptr();
                let prior = *owner.entry(name).or_insert(table);
                assert_eq!(prior, table, "{name} is named by two tables");
            }
        }
        assert!(owner.len() > 30, "{}", owner.len());
    }

    #[test]
    fn every_bracketed_table_ends_with_its_result_and_unmark() {
        for op in Operation::ALL {
            let names: Vec<&str> = steps(op).iter().map(|s| s.name).collect();
            let tail = &names[names.len() - 2..];
            assert!(
                tail == ["R", "U"] || op == Operation::Carry && tail == ["C9", "C10"],
                "{op:?}: {names:?}"
            );
        }
    }
}
