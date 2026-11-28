//! `rwv abort` over several targets one of which it cannot write: another
//! process holds a target's checkout (Busy), or an rwv write of the
//! operation's own was cut short there and cannot be finished
//! (Interrupted). Abort restores every other target, leaves that one as it
//! stands, keeps the record and the starting states, and names the wait or the
//! choice; run again once the hold is gone, or with `--abandon-interrupted`,
//! it ends the operation. rwv is killed between any two steps; the other
//! process lets go of its hold at any time.

use crate::explore::{Budget, Model, Violation};

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// The rule before: a held checkout refuses the whole abort before any
    /// target is restored.
    pub busy_blocks_all: bool,
    /// A partial abort drops the record and starting states though a target is
    /// left unrestored.
    pub drop_after_partial: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub targets: u8,
    pub kills: u8,
    /// The last target starts with an interrupted write of the operation's
    /// instead of another process's hold.
    pub interrupted: bool,
    /// How often another process takes a hold on a target while the
    /// operation stands.
    pub holds: u8,
    pub mutants: Mutants,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum T {
    /// At what the operation moved it to.
    Moved,
    Restored,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Pc {
    Start,
    Line(u8),
    End,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    targets: Vec<T>,
    /// The target another process holds.
    busy: Option<u8>,
    /// The target holding the operation's cut-short write.
    interrupted: Option<u8>,
    record: bool,
    /// This run left a target: it ends keeping the record.
    left: bool,
    abandon: bool,
    proc: Option<Pc>,
    kills: u8,
    wrong: Option<&'static str>,
    race: bool,
    /// An abort ended leaving a target it could have restored.
    skipped: bool,
    holds_left: u8,
}

fn blocked(s: &S, i: u8) -> bool {
    s.busy == Some(i) || s.interrupted == Some(i) && !s.abandon
}

fn step(cfg: &Cfg, s: &mut S) -> String {
    let pc = s.proc.expect("a live abort");
    match pc {
        Pc::Start => {
            if !s.record {
                s.proc = None;
                return "no operation stands".into();
            }
            if cfg.mutants.busy_blocks_all && s.busy.is_some() {
                let free = (0..s.targets.len() as u8)
                    .any(|i| s.targets[i as usize] == T::Moved && !blocked(s, i));
                if free {
                    s.skipped = true;
                }
                s.proc = None;
                return "a target is busy: the abort refused before restoring anything".into();
            }
            s.left = false;
            s.proc = Some(Pc::Line(0));
            "abort".into()
        }
        Pc::Line(i) => {
            let ri = i as usize;
            let next = if ri + 1 < s.targets.len() {
                Pc::Line(i + 1)
            } else {
                Pc::End
            };
            s.proc = Some(next);
            if s.targets[ri] == T::Restored {
                return format!("target {ri}: at its starting state already");
            }
            if blocked(s, i) {
                s.left = true;
                return format!("target {ri}: held or interrupted: left as it stands");
            }
            if s.busy == Some(i) {
                s.race = true;
            }
            if s.interrupted == Some(i) {
                s.interrupted = None;
            }
            s.targets[ri] = T::Restored;
            format!("target {ri}: restored to its starting state")
        }
        Pc::End => {
            s.proc = None;
            if s.left && !cfg.mutants.drop_after_partial {
                return "the record and starting states kept; the wait or the choice named".into();
            }
            if s.targets.iter().any(|t| *t != T::Restored) {
                s.wrong = Some("the operation ended with a target off its starting state");
            }
            s.record = false;
            "every target restored: the record and starting states dropped".into()
        }
    }
}

fn goal(s: &S) -> bool {
    s.proc.is_none() && !s.record
}

pub struct PartialAbortModel {
    pub cfg: Cfg,
}

impl Model for PartialAbortModel {
    type State = S;

    fn initial(&self) -> Vec<(S, String)> {
        let n = self.cfg.targets.clamp(2, 3);
        let last = n - 1;
        vec![(
            S {
                targets: vec![T::Moved; n as usize],
                busy: (!self.cfg.interrupted).then_some(last),
                interrupted: self.cfg.interrupted.then_some(last),
                record: true,
                left: false,
                abandon: false,
                proc: None,
                kills: 0,
                wrong: None,
                race: false,
                skipped: false,
                holds_left: self.cfg.holds,
            },
            format!(
                "{n} targets moved; target {last} {}",
                if self.cfg.interrupted {
                    "interrupted"
                } else {
                    "held by another process"
                }
            ),
        )]
    }

    fn successors(&self, s: &S) -> Vec<(S, String)> {
        let cfg = &self.cfg;
        let mut out = Vec::new();
        match s.proc {
            Some(_) => {
                let mut t = s.clone();
                let l = step(cfg, &mut t);
                out.push((t, l));
                if s.kills < cfg.kills {
                    let mut k = s.clone();
                    k.proc = None;
                    k.kills += 1;
                    out.push((k, "KILL rwv".into()));
                }
            }
            None if s.record => {
                let mut t = s.clone();
                t.proc = Some(Pc::Start);
                t.abandon = false;
                out.push((t, "operator runs rwv abort".into()));
                if s.interrupted.is_some() {
                    let mut t = s.clone();
                    t.proc = Some(Pc::Start);
                    t.abandon = true;
                    out.push((t, "operator runs rwv abort --abandon-interrupted".into()));
                }
            }
            None => {}
        }
        if s.busy.is_some() {
            let mut t = s.clone();
            t.busy = None;
            out.push((t, "the other process lets go of its hold".into()));
        } else if s.holds_left > 0 && s.record {
            for i in 0..s.targets.len() {
                let mut t = s.clone();
                t.busy = Some(i as u8);
                t.holds_left -= 1;
                out.push((t, format!("another process takes a hold on target {i}")));
            }
        }
        out
    }

    fn check(&self, t: &S, _: &str) -> Vec<Violation> {
        let mut v = Vec::new();
        if let Some(w) = t.wrong {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: w.into(),
                recovery: None,
            });
        }
        if t.race {
            v.push(Violation {
                kind: "RACE",
                key: "abort wrote a checkout another process holds".into(),
                recovery: None,
            });
        }
        if t.skipped {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "an abort ended leaving a target it could restore unrestored".into(),
                recovery: None,
            });
        }
        v
    }

    fn terminal(&self, kind: &str) -> bool {
        kind != "RECOVERY-FAILS"
    }

    fn recovery(&self, t: &S) -> Option<Result<usize, Violation>> {
        if t.proc.is_some() || t.wrong.is_some() || t.race || !t.record {
            return None;
        }
        let mut s = t.clone();
        s.busy = None;
        let mut n = 0;
        while !goal(&s) {
            if n > 40 {
                return Some(Err(Violation {
                    kind: "RECOVERY-FAILS",
                    key: "rwv abort, run again once the hold is gone, does not end the operation"
                        .into(),
                    recovery: None,
                }));
            }
            if s.proc.is_none() {
                s.proc = Some(Pc::Start);
                s.abandon = s.interrupted.is_some();
            }
            step(&self.cfg, &mut s);
            if s.wrong.is_some() {
                return Some(Err(Violation {
                    kind: "RECOVERY-FAILS",
                    key: "the rerun ends with a target off its starting state".into(),
                    recovery: None,
                }));
            }
            n += 1;
        }
        Some(Ok(n))
    }

    fn pruned(&self, _: &S) -> bool {
        false
    }

    fn show(&self, s: &S) -> String {
        format!(
            "targets {:?} busy {:?} interrupted {:?} record {} proc {:?}",
            s.targets, s.busy, s.interrupted, s.record, s.proc
        )
    }

    fn budget(&self, s: &S) -> Budget {
        [
            self.cfg.kills.saturating_sub(s.kills),
            s.holds_left,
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
        s.holds_left = b[1];
    }
}
