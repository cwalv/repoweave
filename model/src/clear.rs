//! A move of the project repo inside an operation (a sync's or a landing's
//! bring or integrate) onto a tip that tracks, byte for byte, a generated
//! file the checkout holds untracked: the move first takes the file out of
//! its way, then moves, which writes the file back as the destination holds
//! it. The clear is journaled under the operation's record before it runs,
//! and judged again just before it: a file whose bytes no longer match is
//! the operator's and is left. rwv is killed between any two steps, the
//! operator edits the file at any time, and `--continue` or `rwv abort`
//! ends the operation; abort puts the file back that the operation cleared.

use std::collections::BTreeSet;

use crate::explore::{Budget, Model, Violation};

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// The clear removes the file without judging its bytes again.
    pub clear_unchecked: bool,
    /// The clear is not journaled under the operation's record, so abort
    /// does not know the file was the operation's to put back.
    pub clear_unrecorded: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub kills: u8,
    pub edits: u8,
    pub mutants: Mutants,
}

/// The generated file: the bytes the destination tracks, or the
/// operator's edit.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum F {
    Generated,
    Edit(u8),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Tip {
    Old,
    Dest,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Verb {
    Run,
    Continue,
    Abort,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Pc {
    Start,
    Judge,
    Journal,
    Clear,
    Bring,
    Undo,
    Drop,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    tip: Tip,
    file: Option<F>,
    record: bool,
    /// The clear the operation journaled.
    journaled: bool,
    proc: Option<(Verb, Pc)>,
    obl: BTreeSet<u8>,
    next_id: u8,
    edits_left: u8,
    kills: u8,
    wrong: Option<&'static str>,
}

fn goto(s: &mut S, pc: Pc) {
    if let Some(p) = s.proc.as_mut() {
        p.1 = pc;
    }
}

fn step(cfg: &Cfg, s: &mut S) -> String {
    let (verb, pc) = s.proc.expect("a live verb");
    match pc {
        Pc::Start => match verb {
            Verb::Run => {
                s.record = true;
                goto(s, Pc::Judge);
                "the operation's record and starting state".into()
            }
            Verb::Continue | Verb::Abort if !s.record => {
                s.proc = None;
                "no operation stands".into()
            }
            Verb::Continue => {
                goto(s, Pc::Judge);
                "continue".into()
            }
            Verb::Abort => {
                goto(s, Pc::Undo);
                "abort".into()
            }
        },
        Pc::Judge => {
            if s.tip == Tip::Dest {
                goto(s, Pc::Drop);
                return "the move is done".into();
            }
            match s.file {
                Some(F::Edit(_)) => {
                    s.proc = None;
                    "the file differs from what the destination tracks: refused, naming it".into()
                }
                Some(F::Generated) => {
                    goto(s, Pc::Journal);
                    "the file the destination tracks byte for byte: to clear".into()
                }
                None => {
                    goto(s, Pc::Bring);
                    "nothing in the move's way".into()
                }
            }
        }
        Pc::Journal => {
            if !cfg.mutants.clear_unrecorded {
                s.journaled = true;
            }
            goto(s, Pc::Clear);
            "the clear journaled".into()
        }
        Pc::Clear => match s.file {
            Some(F::Edit(_)) if !cfg.mutants.clear_unchecked => {
                s.proc = None;
                "the file changed since it was judged: left, refused".into()
            }
            _ => {
                s.file = None;
                goto(s, Pc::Bring);
                "the file taken out of the move's way".into()
            }
        },
        Pc::Bring => {
            if s.file.is_some() {
                s.proc = None;
                return "a file stands in the move's way: refused".into();
            }
            s.tip = Tip::Dest;
            s.file = Some(F::Generated);
            goto(s, Pc::Drop);
            "moved; the destination's file written".into()
        }
        Pc::Undo => {
            s.tip = Tip::Old;
            if s.journaled && s.file.is_none() {
                s.file = Some(F::Generated);
            }
            goto(s, Pc::Drop);
            "back at the starting state, the cleared file put back".into()
        }
        Pc::Drop => {
            if verb == Verb::Abort && s.file.is_none() {
                s.wrong = Some("abort ended with the generated file gone from the pre-op tip");
            }
            s.record = false;
            s.journaled = false;
            s.proc = None;
            "the record dropped".into()
        }
    }
}

fn present(s: &S) -> BTreeSet<u8> {
    match s.file {
        Some(F::Edit(x)) => [x].into_iter().collect(),
        _ => BTreeSet::new(),
    }
}

fn loss(s: &S) -> bool {
    !s.obl.is_subset(&present(s))
}

fn goal(s: &S) -> bool {
    s.proc.is_none() && !s.record
}

pub struct ClearModel {
    pub cfg: Cfg,
}

impl ClearModel {
    fn drive(&self, from: &S, verb: Verb) -> Result<usize, String> {
        let mut s = from.clone();
        if let Some(F::Edit(_)) = s.file {
            s.file = Some(F::Generated);
            s.obl.clear();
        }
        let mut n = 0;
        while !goal(&s) {
            if n > 30 {
                return Err("does not end".into());
            }
            if s.proc.is_none() {
                if n > 0 {
                    return Err("refuses again with nothing changed".into());
                }
                s.proc = Some((verb, Pc::Start));
            }
            step(&self.cfg, &mut s);
            if s.wrong.is_some() || loss(&s) {
                return Err("loses or writes wrong".into());
            }
            n += 1;
        }
        if s.file.is_none() {
            return Err("ends with the generated file gone".into());
        }
        Ok(n)
    }
}

impl Model for ClearModel {
    type State = S;

    fn initial(&self) -> Vec<(S, String)> {
        vec![(
            S {
                tip: Tip::Old,
                file: Some(F::Generated),
                record: false,
                journaled: false,
                proc: Some((Verb::Run, Pc::Start)),
                obl: BTreeSet::new(),
                next_id: 0,
                edits_left: self.cfg.edits,
                kills: 0,
                wrong: None,
            },
            "the generated file untracked, the destination tracking it byte for byte".into(),
        )]
    }

    fn successors(&self, s: &S) -> Vec<(S, String)> {
        let mut out = Vec::new();
        match s.proc {
            Some(_) => {
                let mut t = s.clone();
                let l = step(&self.cfg, &mut t);
                out.push((t, l));
                let mut k = s.clone();
                k.proc = None;
                k.kills += 1;
                out.push((k, "KILL rwv".into()));
            }
            None if s.record => {
                for (verb, l) in [
                    (Verb::Continue, "operator runs --continue"),
                    (Verb::Abort, "operator runs rwv abort"),
                ] {
                    let mut t = s.clone();
                    t.proc = Some((verb, Pc::Start));
                    out.push((t, l.into()));
                }
            }
            None => {}
        }
        if s.edits_left > 0 && s.file.is_some() {
            let mut t = s.clone();
            t.file = Some(F::Edit(t.next_id));
            t.obl = [t.next_id].into_iter().collect();
            t.next_id += 1;
            t.edits_left -= 1;
            out.push((t, format!("operator edits the file as T{}", s.next_id)));
        }
        out
    }

    fn check(&self, t: &S, label: &str) -> Vec<Violation> {
        let mut v = Vec::new();
        if loss(t) {
            v.push(Violation {
                kind: "LOSS",
                key: label.into(),
                recovery: None,
            });
        }
        if let Some(w) = t.wrong {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: w.into(),
                recovery: None,
            });
        }
        v
    }

    fn terminal(&self, kind: &str) -> bool {
        kind != "RECOVERY-FAILS"
    }

    fn recovery(&self, t: &S) -> Option<Result<usize, Violation>> {
        if t.proc.is_some() || !t.record || loss(t) || t.wrong.is_some() {
            return None;
        }
        let mut longest = 0;
        for verb in [Verb::Continue, Verb::Abort] {
            match self.drive(t, verb) {
                Ok(n) => longest = longest.max(n),
                Err(why) => {
                    return Some(Err(Violation {
                        kind: "RECOVERY-FAILS",
                        key: format!("{verb:?}: {why}"),
                        recovery: None,
                    }))
                }
            }
        }
        Some(Ok(longest))
    }

    fn pruned(&self, t: &S) -> bool {
        t.kills > self.cfg.kills
    }

    fn show(&self, s: &S) -> String {
        format!(
            "tip {:?} file {:?} record {} journaled {}",
            s.tip, s.file, s.record, s.journaled
        )
    }

    fn budget(&self, s: &S) -> Budget {
        [
            self.cfg.kills.saturating_sub(s.kills),
            s.edits_left,
            0,
            0,
            0,
            0,
            0,
            0,
        ]
    }

    fn set_budget(&self, s: &mut S, b: Budget) {
        s.kills = self.cfg.kills - b[0];
        s.edits_left = b[1];
    }
}
