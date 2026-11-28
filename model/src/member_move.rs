//! `rwv member move`: members change projects as one operation over two
//! project repos, the destination's add and then the source's remove, each
//! written to disk and committed under the operation's key, which is how
//! abort knows the commit as the operation's, under the operation's record
//! and a starting state of each repo. rwv is killed between any two steps;
//! `--continue` judges what is done from each repo's committed manifest and
//! goes on, and `rwv abort` moves each branch the operation committed on
//! back to its starting state.

use crate::explore::{Budget, Model, Violation};

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// A side's commit is known to abort only through its tip journaled
    /// after it, not through the commit's own keyed record, so a kill
    /// between the two leaves a commit abort reads as foreign.
    pub journal_after_commit: bool,
    /// The continue judges what is done from the manifest on disk, not the
    /// committed one.
    pub progress_from_disk: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub kills: u8,
    pub mutants: Mutants,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Side {
    /// The manifest on disk holds the side's change.
    written: bool,
    /// The branch stands at the operation's commit of the change.
    committed: bool,
    /// Abort can tell that commit as the operation's.
    known: bool,
}

const DEST: usize = 0;
const SOURCE: usize = 1;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Verb {
    Run,
    Continue,
    Abort,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Pc {
    Start,
    Write(u8),
    Commit(u8),
    Journal(u8),
    Back(u8),
    Drop,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    sides: [Side; 2],
    record: bool,
    proc: Option<(Verb, Pc)>,
    kills: u8,
    wrong: Option<&'static str>,
}

fn goto(s: &mut S, pc: Pc) {
    if let Some(p) = s.proc.as_mut() {
        p.1 = pc;
    }
}

fn done(cfg: &Cfg, side: &Side) -> bool {
    match cfg.mutants.progress_from_disk {
        true => side.written,
        false => side.committed,
    }
}

fn next_side(i: u8) -> Pc {
    if (i as usize) == DEST {
        Pc::Write(SOURCE as u8)
    } else {
        Pc::Drop
    }
}

fn step(cfg: &Cfg, s: &mut S) -> String {
    let (verb, pc) = s.proc.expect("a live verb");
    match pc {
        Pc::Start => match verb {
            Verb::Run => {
                s.record = true;
                goto(s, Pc::Write(DEST as u8));
                "the record and a starting state of each project repo".into()
            }
            Verb::Continue | Verb::Abort if !s.record => {
                s.proc = None;
                "no operation stands".into()
            }
            Verb::Continue => {
                goto(s, Pc::Write(DEST as u8));
                "continue".into()
            }
            Verb::Abort => {
                goto(s, Pc::Back(DEST as u8));
                "abort".into()
            }
        },
        Pc::Write(i) => {
            let side = &mut s.sides[i as usize];
            if done(cfg, side) {
                goto(s, next_side(i));
                return format!("side {i}: its commit stands: nothing to do");
            }
            side.written = true;
            goto(s, Pc::Commit(i));
            format!("side {i}: manifest and lock written")
        }
        Pc::Commit(i) => {
            let side = &mut s.sides[i as usize];
            side.committed = true;
            if cfg.mutants.journal_after_commit {
                goto(s, Pc::Journal(i));
            } else {
                side.known = true;
                goto(s, next_side(i));
            }
            format!("side {i}: committed under the operation's key")
        }
        Pc::Journal(i) => {
            s.sides[i as usize].known = true;
            goto(s, next_side(i));
            format!("side {i}: its tip journaled")
        }
        Pc::Back(i) => {
            let side = &mut s.sides[i as usize];
            if side.committed && !side.known {
                s.proc = None;
                return format!(
                    "side {i}: left at a commit this operation did not write: abort refuses"
                );
            }
            *side = Side {
                written: false,
                committed: false,
                known: false,
            };
            goto(
                s,
                if (i as usize) == DEST {
                    Pc::Back(SOURCE as u8)
                } else {
                    Pc::Drop
                },
            );
            format!("side {i}: back at its starting state")
        }
        Pc::Drop => {
            let moved = s.sides.iter().all(|x| x.committed);
            let back = s.sides.iter().all(|x| !x.committed && !x.written);
            if !(moved || back) {
                s.wrong = Some("the operation ended with one side moved and the other not");
            }
            s.record = false;
            s.proc = None;
            "the record and starting states dropped".into()
        }
    }
}

fn goal(s: &S) -> bool {
    s.proc.is_none() && !s.record
}

pub struct MemberMoveModel {
    pub cfg: Cfg,
}

impl MemberMoveModel {
    fn drive(&self, from: &S, verb: Verb) -> Result<usize, String> {
        let mut s = from.clone();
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
            if s.wrong.is_some() {
                return Err("ends half moved".into());
            }
            n += 1;
        }
        Ok(n)
    }
}

impl Model for MemberMoveModel {
    type State = S;

    fn initial(&self) -> Vec<(S, String)> {
        let side = Side {
            written: false,
            committed: false,
            known: false,
        };
        vec![(
            S {
                sides: [side; 2],
                record: false,
                proc: Some((Verb::Run, Pc::Start)),
                kills: 0,
                wrong: None,
            },
            "the member listed by the source project".into(),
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
        out
    }

    fn check(&self, t: &S, _: &str) -> Vec<Violation> {
        t.wrong
            .map(|w| Violation {
                kind: "WRONG-WRITE",
                key: w.into(),
                recovery: None,
            })
            .into_iter()
            .collect()
    }

    fn terminal(&self, kind: &str) -> bool {
        kind != "RECOVERY-FAILS"
    }

    fn recovery(&self, t: &S) -> Option<Result<usize, Violation>> {
        if t.proc.is_some() || !t.record || t.wrong.is_some() {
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
        format!("record {} sides {:?}", s.record, s.sides)
    }

    fn budget(&self, s: &S) -> Budget {
        [self.cfg.kills.saturating_sub(s.kills), 0, 0, 0, 0, 0, 0, 0]
    }

    fn set_budget(&self, s: &mut S, b: Budget) {
        s.kills = self.cfg.kills - b[0];
    }
}
