//! `rwv update --remote`: each repo whose branch the remote has moved past
//! is reset to the remote's tip as a ref, then pinned in the lock, under the
//! operation's record; rwv killed between any two steps, then `--continue`
//! or `rwv abort`.
//!
//! The continue goes on from what the record journaled for each repo, not
//! from divergence read again: a branch reset before the kill no longer
//! diverges, and is still the operation's to pin. The first repo is the
//! project, whose pin is the relock commit the operation journals and makes
//! on its branch: a continue meeting that commit at the branch's tip does not
//! reset over it.

use crate::explore::{Budget, Model, Violation};

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// The continue reads each repo's divergence again instead of the
    /// record's plan for it.
    pub recompute: bool,
    /// The continue's reset of the project ignores the relock commit the
    /// operation journaled, and resets over it as over a foreign commit.
    pub reset_over_relock: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub repos: u8,
    pub kills: u8,
    pub mutants: Mutants,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum At {
    Local,
    Remote,
    /// The operation's own relock commit, on the remote's tip.
    Relocked,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Repo {
    branch: At,
    lock: At,
    /// The record's plan for the repo: reset it to the remote.
    planned: Option<bool>,
    pinned: bool,
    /// The relock commit the operation journaled for this repo.
    relock_journaled: bool,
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
    Plan(u8),
    Reset(u8),
    Pin(u8),
    Undo(u8),
    Drop,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    repos: Vec<Repo>,
    record: bool,
    proc: Option<(Verb, Pc)>,
    kills: u8,
    untruthful: Option<&'static str>,
    /// A restore point the operation kept, as foreign, of a commit it wrote.
    own_kept: bool,
}

fn goto(s: &mut S, pc: Pc) {
    if let Some(p) = s.proc.as_mut() {
        p.1 = pc;
    }
}

fn after(s: &S, i: u8, verb: Verb) -> Pc {
    if (i as usize) + 1 < s.repos.len() {
        match verb {
            Verb::Abort => Pc::Undo(i + 1),
            Verb::Run | Verb::Continue => Pc::Plan(i + 1),
        }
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
                goto(s, Pc::Plan(0));
                "the operation's record".into()
            }
            Verb::Continue | Verb::Abort if !s.record => {
                s.proc = None;
                "no operation stands".into()
            }
            Verb::Continue => {
                goto(s, Pc::Plan(0));
                "continue".into()
            }
            Verb::Abort => {
                goto(s, Pc::Undo(0));
                "abort".into()
            }
        },
        Pc::Plan(i) => {
            let ri = i as usize;
            let diverges = s.repos[ri].branch != At::Remote;
            let reset = match s.repos[ri].planned {
                Some(p) if !cfg.mutants.recompute => p,
                _ => diverges,
            };
            s.repos[ri].planned = Some(reset);
            goto(
                s,
                if reset {
                    Pc::Reset(i)
                } else {
                    after(s, i, verb)
                },
            );
            format!("repo {ri}: plan journaled: reset {reset}")
        }
        Pc::Reset(i) => {
            let r = &mut s.repos[i as usize];
            if r.branch == At::Relocked && r.relock_journaled && !cfg.mutants.reset_over_relock {
                goto(s, after(s, i, verb));
                return format!("repo {i}: at the relock commit the operation journaled: no reset");
            }
            if r.branch == At::Relocked {
                s.own_kept = true;
            }
            r.branch = At::Remote;
            goto(s, Pc::Pin(i));
            format!("repo {i}: branch reset to the remote's tip as a ref")
        }
        Pc::Pin(i) => {
            let r = &mut s.repos[i as usize];
            if i == 0 {
                r.relock_journaled = true;
                r.branch = At::Relocked;
            }
            r.lock = r.branch;
            r.pinned = true;
            goto(s, after(s, i, verb));
            format!("repo {i}: pinned in the lock")
        }
        Pc::Undo(i) => {
            let r = &mut s.repos[i as usize];
            r.branch = At::Local;
            r.lock = At::Local;
            r.relock_journaled = false;
            goto(s, after(s, i, verb));
            format!("repo {i}: branch and pin back at the starting state")
        }
        Pc::Drop => {
            if s.repos.iter().any(|r| {
                r.lock != r.branch || r.planned == Some(true) && verb != Verb::Abort && !r.pinned
            }) {
                s.untruthful = Some("the operation ended with a branch it moved not pinned");
            }
            for r in s.repos.iter_mut() {
                r.planned = None;
                r.pinned = false;
                r.relock_journaled = false;
            }
            s.record = false;
            s.proc = None;
            "the record dropped".into()
        }
    }
}

fn goal(s: &S) -> bool {
    s.proc.is_none() && !s.record
}

pub struct UpdateModel {
    pub cfg: Cfg,
}

impl Model for UpdateModel {
    type State = S;

    fn initial(&self) -> Vec<(S, String)> {
        let repo = Repo {
            branch: At::Local,
            lock: At::Local,
            planned: None,
            pinned: false,
            relock_journaled: false,
        };
        vec![(
            S {
                repos: vec![repo; self.cfg.repos.clamp(1, 3) as usize],
                record: false,
                proc: Some((Verb::Run, Pc::Start)),
                kills: 0,
                untruthful: None,
                own_kept: false,
            },
            "every branch behind its remote".into(),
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
        let mut v: Vec<Violation> = t
            .untruthful
            .map(|w| Violation {
                kind: "RECORD-UNTRUTHFUL",
                key: w.into(),
                recovery: None,
            })
            .into_iter()
            .collect();
        if t.own_kept {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "a reset kept the operation's own relock commit as foreign and reset over it"
                    .into(),
                recovery: None,
            });
        }
        v
    }

    fn terminal(&self, kind: &str) -> bool {
        kind != "RECOVERY-FAILS"
    }

    fn recovery(&self, t: &S) -> Option<Result<usize, Violation>> {
        if t.proc.is_some() || t.untruthful.is_some() || t.own_kept {
            return None;
        }
        for verb in [Verb::Continue, Verb::Abort] {
            let mut s = t.clone();
            let mut n = 0;
            while !goal(&s) {
                if n > 40 || s.untruthful.is_some() {
                    return Some(Err(Violation {
                        kind: "RECOVERY-FAILS",
                        key: format!("{verb:?} does not end the operation cleanly"),
                        recovery: None,
                    }));
                }
                if s.proc.is_none() {
                    s.proc = Some((verb, Pc::Start));
                }
                step(&self.cfg, &mut s);
                n += 1;
            }
        }
        Some(Ok(0))
    }

    fn pruned(&self, t: &S) -> bool {
        t.kills > self.cfg.kills
    }

    fn show(&self, s: &S) -> String {
        format!("record {} repos {:?}", s.record, s.repos)
    }

    fn budget(&self, s: &S) -> Budget {
        [self.cfg.kills.saturating_sub(s.kills), 0, 0, 0, 0, 0, 0, 0]
    }

    fn set_budget(&self, s: &mut S, b: Budget) {
        s.kills = self.cfg.kills - b[0];
    }
}
