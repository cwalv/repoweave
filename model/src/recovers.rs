//! Who finishes a bring or commit a kill cut short: the rule of R5's table
//! of recovering verbs, explored over every interrupted write a checkout can
//! hold and every call that may meet it.
//!
//! A write is keyed to the operation that made it, or to none when a verb
//! made it outside any operation. A call is an operation's own step (its
//! `--continue` or `abort` included), or a verb run outside any operation,
//! of one kind of write. The rule says which calls finish which writes;
//! every other call refuses `Interrupted`, naming the verb that does and
//! `--abandon-interrupted`.
//!
//! What is checked: no call finishes a write another operation still owns,
//! a write outside any operation from inside one, or one of another row of
//! the table (`WRONG-WRITE`); and
//! every interrupted write has a verb that finishes it with no flag, while
//! its operation still stands or when it had none (`RECOVERY-FAILS`). A
//! write whose operation is gone leaves `--abandon-interrupted` as its exit.

use std::collections::BTreeSet;

use crate::explore::{Model, Violation};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Kind {
    BringUp,
    Advance,
    Switch,
    Detach,
    Commit,
}

impl Kind {
    /// The row of the table: a keyless write is finished by a verb that
    /// makes writes of its row, outside any operation.
    fn row(self) -> u8 {
        match self {
            Kind::BringUp => 0,
            Kind::Advance | Kind::Switch | Kind::Detach => 1,
            Kind::Commit => 2,
        }
    }

    pub const ALL: [Kind; 5] = [
        Kind::BringUp,
        Kind::Advance,
        Kind::Switch,
        Kind::Detach,
        Kind::Commit,
    ];
}

/// The operation a write or a call belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Op {
    A,
    B,
}

/// Who calls: a step of an operation, or a verb outside any.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct Caller {
    pub op: Option<Op>,
    pub kind: Kind,
    /// The `--continue` of another verb than the one whose record stands.
    pub wrong_verb: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// A call finishes a write whatever operation keys it.
    pub any_key: bool,
    /// An operation's step also finishes a keyless move or commit.
    pub op_finishes_keyless: bool,
    /// A verb outside any operation leaves a keyless move of its own row.
    pub keyless_move_refused: bool,
    /// A verb outside any operation finishes a keyless write of any row.
    pub keyless_any_row: bool,
    /// `rwv lock --commit` leaves a keyless commit.
    pub keyless_commit_refused: bool,
    /// An operation whose own write's checkout the operator moved after the
    /// kill has no line that ends it: its continue and abort refuse
    /// `Moved` and name nothing else.
    pub moved_dead_end: bool,
    /// The `--continue` of another verb recovers the operation's write
    /// before it refuses.
    pub wrong_verb_recovers: bool,
    /// A verb outside any operation keys its write to an operation whose
    /// record stands in the workspace, as a walk up for an op record does.
    pub adopts_standing_key: bool,
}

/// Whether `caller` finishes the interrupted `kind` of write `owner` keys.
pub fn finishes(owner: Option<Op>, kind: Kind, caller: Caller, m: &Mutants) -> bool {
    if caller.wrong_verb && !m.wrong_verb_recovers {
        return false;
    }
    if m.any_key {
        return true;
    }
    match (owner, kind) {
        (Some(op), _) => caller.op == Some(op),
        (None, Kind::BringUp) => true,
        (None, _) if caller.op.is_some() => m.op_finishes_keyless,
        (None, _) if m.keyless_any_row => true,
        (None, Kind::Advance | Kind::Switch | Kind::Detach) => {
            caller.kind.row() == kind.row() && !m.keyless_move_refused
        }
        (None, Kind::Commit) => caller.kind == Kind::Commit && !m.keyless_commit_refused,
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    /// The interrupted write: its kind and the operation that keys it.
    marker: Option<(Kind, Option<Op>)>,
    /// The operator moved the interrupted write's checkout after the kill.
    moved: bool,
    /// Who made the write: an operation's step, or a verb outside any.
    made_by: Option<Op>,
    /// The operations whose records stand.
    standing: BTreeSet<Op>,
    wrong: Option<String>,
    calls: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub calls: u8,
    pub mutants: Mutants,
}

pub struct RecoversModel {
    cfg: Cfg,
}

impl RecoversModel {
    pub fn new(cfg: Cfg) -> Self {
        Self { cfg }
    }

    fn callers(s: &S) -> Vec<Caller> {
        let mut out = Vec::new();
        for kind in Kind::ALL {
            out.push(Caller {
                op: None,
                kind,
                wrong_verb: false,
            });
            for op in &s.standing {
                for wrong_verb in [false, true] {
                    out.push(Caller {
                        op: Some(*op),
                        kind,
                        wrong_verb,
                    });
                }
            }
        }
        out
    }

    /// The call R5's table advises for the interrupted write, `None` where
    /// only `--abandon-interrupted` is left.
    fn advised(s: &S) -> Option<Caller> {
        let (kind, owner) = s.marker?;
        match owner {
            Some(op) if s.standing.contains(&op) => Some(Caller {
                op: Some(op),
                kind,
                wrong_verb: false,
            }),
            Some(_) => None,
            None => Some(Caller {
                op: None,
                kind: match kind {
                    Kind::Detach => Kind::Switch,
                    other => other,
                },
                wrong_verb: false,
            }),
        }
    }
}

impl Model for RecoversModel {
    type State = S;

    fn initial(&self) -> Vec<(S, String)> {
        let mut out = Vec::new();
        for kind in Kind::ALL {
            let mut standing = BTreeSet::new();
            standing.insert(Op::A);
            let key = self.cfg.mutants.adopts_standing_key.then_some(Op::A);
            out.push((
                S {
                    marker: Some((kind, key)),
                    moved: false,
                    made_by: None,
                    standing,
                    wrong: None,
                    calls: 0,
                },
                format!("{kind:?} a verb outside any operation began, A's record standing, keyed {key:?}"),
            ));
            for owner in [None, Some(Op::A)] {
                for a_stands in [true, false] {
                    for b_stands in [true, false] {
                        let mut standing = BTreeSet::new();
                        if a_stands {
                            standing.insert(Op::A);
                        }
                        if b_stands {
                            standing.insert(Op::B);
                        }
                        out.push((
                            S {
                                marker: Some((kind, owner)),
                                moved: false,
                                made_by: owner,
                                standing,
                                wrong: None,
                                calls: 0,
                            },
                            format!(
                                "{kind:?} interrupted, keyed {owner:?}, A {a_stands} B {b_stands}"
                            ),
                        ));
                    }
                }
            }
        }
        out
    }

    fn successors(&self, s: &S) -> Vec<(S, String)> {
        let mut out = Vec::new();
        let Some((kind, owner)) = s.marker else {
            return out;
        };
        if !s.moved {
            let mut t = s.clone();
            t.moved = true;
            t.calls += 1;
            out.push((t, "operator moves the interrupted write's checkout".into()));
        }
        if let Some(op) = owner.filter(|op| s.moved && s.standing.contains(op)) {
            if !self.cfg.mutants.moved_dead_end {
                let mut t = s.clone();
                t.marker = None;
                t.calls += 1;
                out.push((
                    t,
                    format!("{op:?}'s abort takes the interrupted line, or its --continue --abandon-interrupted: kept first, the marker dropped"),
                ));
            }
        }
        for caller in Self::callers(s) {
            let mut t = s.clone();
            t.calls += 1;
            let owners = owner.is_some_and(|op| caller.op == Some(op) && !caller.wrong_verb);
            if s.moved && owners {
                out.push((t, format!("{caller:?} refuses Moved")));
                continue;
            }
            if finishes(owner, kind, caller, &self.cfg.mutants) {
                let foreign = match owner {
                    Some(op) => {
                        (caller.op != Some(op) || caller.wrong_verb) && s.standing.contains(&op)
                    }
                    None => {
                        kind != Kind::BringUp
                            && (caller.op.is_some() || caller.kind.row() != kind.row())
                    }
                };
                if foreign {
                    t.wrong = Some(format!("{caller:?} finished {kind:?} keyed {owner:?}"));
                }
                if s.made_by.is_none() && caller.op.is_some() && kind != Kind::BringUp {
                    t.wrong = Some(format!(
                        "{caller:?} finished a {kind:?} a verb outside any operation made"
                    ));
                }
                t.marker = None;
                out.push((t, format!("{caller:?} finishes")));
            } else {
                out.push((t, format!("{caller:?} refuses Interrupted")));
            }
        }
        for op in s.standing.clone() {
            let mut t = s.clone();
            t.standing.remove(&op);
            t.calls += 1;
            out.push((t, format!("{op:?}'s record is discarded")));
        }
        out
    }

    fn check(&self, t: &S, _label: &str) -> Vec<Violation> {
        match &t.wrong {
            Some(why) => vec![Violation {
                kind: "WRONG-WRITE",
                key: why.clone(),
                recovery: None,
            }],
            None => Vec::new(),
        }
    }

    fn terminal(&self, kind: &str) -> bool {
        kind != "RECOVERY-FAILS"
    }

    fn recovery(&self, t: &S) -> Option<Result<usize, Violation>> {
        let (kind, owner) = t.marker?;
        let Some(caller) = Self::advised(t) else {
            return Some(Ok(1));
        };
        if t.moved && caller.op.is_some() {
            return Some(match self.cfg.mutants.moved_dead_end {
                false => Ok(1),
                true => Err(Violation {
                    kind: "RECOVERY-FAILS",
                    key: format!(
                        "{kind:?} keyed {owner:?}, its checkout moved: the operation's continue and abort refuse Moved and name no line that ends it"
                    ),
                    recovery: Some(vec![format!("{caller:?} refuses Moved")]),
                }),
            });
        }
        Some(match finishes(owner, kind, caller, &self.cfg.mutants) {
            true => Ok(1),
            false => Err(Violation {
                kind: "RECOVERY-FAILS",
                key: format!(
                    "{kind:?} keyed {owner:?}: {caller:?} refuses, so only a flag ends it"
                ),
                recovery: Some(vec![format!("{caller:?} refuses Interrupted")]),
            }),
        })
    }

    fn pruned(&self, t: &S) -> bool {
        t.calls > self.cfg.calls
    }

    fn show(&self, s: &S) -> String {
        format!(
            "{:?}{} standing {:?}",
            s.marker,
            if s.moved { " moved" } else { "" },
            s.standing
        )
    }
}
