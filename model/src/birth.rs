//! A member's birth in `rwv update`: the member is cloned with no branch and
//! no file, a keyless switch makes its branch at the lock's pin (or, with no
//! pin, at the remote's tip) and writes the files, and the branch is set to
//! take in from its declared branch. The same run then aligns the member from
//! the store view it holds. No operation record: a kill anywhere is finished
//! by running `rwv update` again, which aligns the member as it finds it,
//! first finishing a switch a kill cut short from that switch's marker. That
//! finish is `recovers_keyless`'s rule: alignment, outside any operation,
//! finishes the keyless writes of the switch's row before it moves a member,
//! so an interrupted switch is always finished by the rerun that meets it. A
//! kill before the switch is marked leaves a clone with no branch and no
//! marker, which alignment brings onto its branch as any branchless checkout.

use crate::explore::{Budget, Model, Violation};

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// The switch's effect leaves out the branch it made, so the view the
    /// run aligns from still reads the member as having none.
    pub create_twice: bool,
    /// A run meeting a clone with no branch takes it as aligned.
    pub unborn_unaligned: bool,
    /// The clone makes the remote's default branch at the remote's tip, and
    /// the birth's switch moves it back to the pin.
    pub clone_makes_branch: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    /// The lock pins the member behind the remote's tip.
    pub pinned: bool,
    pub kills: u8,
    pub mutants: Mutants,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum At {
    Pin,
    Tip,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Pc {
    Start,
    Clone,
    SwitchMark,
    SwitchMove,
    SwitchUnmark,
    TakeIn,
    Align,
    Done,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    cloned: bool,
    branch: Option<At>,
    takes_in: bool,
    /// A keyless switch's marker in the checkout.
    marker: bool,
    /// The branch the running verb's store view holds.
    seen: Option<At>,
    proc: Option<Pc>,
    /// A run ended; cleared when the operator runs one again.
    ended: bool,
    created_twice: bool,
    kills: u8,
}

fn birth_point(cfg: &Cfg) -> At {
    if cfg.pinned {
        At::Pin
    } else {
        At::Tip
    }
}

fn step(cfg: &Cfg, s: &mut S) -> String {
    let pc = s.proc.expect("a live run");
    match pc {
        Pc::Start => {
            s.seen = s.branch;
            if s.cloned {
                s.proc = Some(Pc::Align);
                "the member is on disk: align it".into()
            } else {
                s.proc = Some(Pc::Clone);
                "the member is not on disk: clone it".into()
            }
        }
        Pc::Clone => {
            s.cloned = true;
            if cfg.mutants.clone_makes_branch {
                s.branch = Some(At::Tip);
                s.takes_in = true;
                s.seen = s.branch;
                s.proc = Some(Pc::SwitchMark);
                return "cloned, on the remote's default branch at its tip".into();
            }
            s.proc = Some(Pc::SwitchMark);
            "cloned with no branch and no file".into()
        }
        Pc::SwitchMark => {
            s.marker = true;
            s.proc = Some(Pc::SwitchMove);
            "switch-marked".into()
        }
        Pc::SwitchMove => {
            s.branch = Some(birth_point(cfg));
            if !cfg.mutants.create_twice {
                s.seen = s.branch;
            }
            s.proc = Some(Pc::SwitchUnmark);
            "switch-moved: the branch made at its start, its files written".into()
        }
        Pc::SwitchUnmark => {
            s.marker = false;
            s.proc = Some(Pc::TakeIn);
            "the switch's marker removed".into()
        }
        Pc::TakeIn => {
            s.takes_in = true;
            s.proc = Some(Pc::Align);
            "the branch takes in from its declared branch".into()
        }
        Pc::Align => {
            if s.marker {
                s.marker = false;
                s.seen = s.branch;
                return "a switch a kill cut short, finished from its marker".into();
            }
            s.proc = Some(Pc::Done);
            match s.seen {
                None if cfg.mutants.unborn_unaligned => {
                    "a clone with no branch, taken as aligned".into()
                }
                None => {
                    if s.branch.is_some() {
                        s.created_twice = true;
                        s.proc = None;
                        return "the branch made again where the store holds it: refused".into();
                    }
                    s.branch = Some(birth_point(cfg));
                    s.takes_in = true;
                    "a clone with no branch brought onto its branch at the pin".into()
                }
                Some(_) if !s.takes_in => {
                    s.takes_in = true;
                    "the branch given its declared branch to take in from".into()
                }
                Some(_) => "aligned as found".into(),
            }
        }
        Pc::Done => {
            s.proc = None;
            s.ended = true;
            "the update ends".into()
        }
    }
}

fn goal(cfg: &Cfg, s: &S) -> bool {
    s.proc.is_none() && s.cloned && s.branch == Some(birth_point(cfg)) && s.takes_in && !s.marker
}

pub struct BirthModel {
    pub cfg: Cfg,
}

impl Model for BirthModel {
    type State = S;

    fn initial(&self) -> Vec<(S, String)> {
        vec![(
            S {
                cloned: false,
                branch: None,
                takes_in: false,
                marker: false,
                seen: None,
                proc: Some(Pc::Start),
                ended: false,
                created_twice: false,
                kills: 0,
            },
            "the member is not on disk".into(),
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
            None if !goal(&self.cfg, s) && !s.created_twice => {
                let mut t = s.clone();
                t.proc = Some(Pc::Start);
                t.ended = false;
                out.push((t, "operator runs rwv update again".into()));
            }
            None => {}
        }
        out
    }

    fn check(&self, t: &S, _: &str) -> Vec<Violation> {
        let mut v = Vec::new();
        if t.created_twice {
            v.push(Violation {
                kind: "VIEW-DRIFT",
                key: "alignment makes the branch the birth made: the view it holds lacks it".into(),
                recovery: None,
            });
        }
        if t.ended && !goal(&self.cfg, t) {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "an update ended with the member not on its branch at its pin, taking in \
                      from its declared branch"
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
        if t.proc.is_some() || t.ended || t.created_twice {
            return None;
        }
        let mut s = t.clone();
        s.proc = Some(Pc::Start);
        let mut n = 0;
        while s.proc.is_some() {
            if n > 40 {
                break;
            }
            step(&self.cfg, &mut s);
            n += 1;
        }
        match goal(&self.cfg, &s) {
            true => Some(Ok(n)),
            false => Some(Err(Violation {
                kind: "RECOVERY-FAILS",
                key: "running rwv update again does not bring the member onto its branch at \
                      its pin"
                    .into(),
                recovery: None,
            })),
        }
    }

    fn pruned(&self, t: &S) -> bool {
        t.kills > self.cfg.kills
    }

    fn show(&self, s: &S) -> String {
        format!(
            "cloned {} branch {:?} takes_in {} marker {} seen {:?} proc {:?}",
            s.cloned, s.branch, s.takes_in, s.marker, s.seen, s.proc
        )
    }

    fn budget(&self, s: &S) -> Budget {
        [self.cfg.kills.saturating_sub(s.kills), 0, 0, 0, 0, 0, 0, 0]
    }

    fn set_budget(&self, s: &mut S, b: Budget) {
        s.kills = self.cfg.kills - b[0];
    }
}
