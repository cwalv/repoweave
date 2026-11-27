//! `rwv retire`: a project reduced to a pointer. Every check is judged
//! before anything moves (a member clone holding work no remote has
//! refuses); then the retired manifest and the pointer are written and
//! committed as one project commit, and only then is each member clone no
//! other project names removed, each removal judging its clone again. No
//! operation record: a kill anywhere is finished by running `rwv retire`
//! again, which, meeting the retired manifest, finishes what the first run
//! left. The operator works in the member clones before, during and after.

use crate::explore::{Budget, Model, Violation};

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// A run meeting the retired manifest on disk takes the retirement as
    /// committed, though a kill may have cut it short before its commit.
    pub rerun_skips_commit: bool,
    /// A clone is removed as planned, without judging it again.
    pub remove_unchecked: bool,
    /// The clones are removed before the retirement is committed.
    pub remove_first: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub members: u8,
    /// The last member is named by another project too.
    pub shared: bool,
    pub kills: u8,
    pub edits: u8,
    pub mutants: Mutants,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Manifest {
    Live,
    /// The retired manifest and pointer written, not yet committed.
    Written,
    Committed,
}

/// A member clone: absent, or present holding the operator's work no
/// remote has (`Some(n)`, the edit) or nothing unpublished (`None`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Member {
    Gone,
    Present(Option<u8>),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Pc {
    Judge,
    Write,
    Commit,
    Remove(u8),
    Done,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    manifest: Manifest,
    clones: Vec<Member>,
    proc: Option<Pc>,
    next_id: u8,
    lost: bool,
    edits_left: u8,
    kills: u8,
}

fn shared(cfg: &Cfg, i: usize) -> bool {
    cfg.shared && i + 1 == cfg.members as usize
}

fn after_remove(cfg: &Cfg, i: u8) -> Pc {
    if i + 1 < cfg.members {
        Pc::Remove(i + 1)
    } else if cfg.mutants.remove_first {
        Pc::Write
    } else {
        Pc::Done
    }
}

fn removing_first(cfg: &Cfg) -> Pc {
    if cfg.mutants.remove_first {
        Pc::Remove(0)
    } else {
        Pc::Write
    }
}

fn step(cfg: &Cfg, s: &mut S) -> String {
    let pc = s.proc.expect("a live run");
    match pc {
        Pc::Judge => match s.manifest {
            Manifest::Committed => {
                s.proc = Some(Pc::Remove(0));
                "the manifest is retired and committed: finish removing the clones".into()
            }
            Manifest::Written if cfg.mutants.rerun_skips_commit => {
                s.proc = Some(Pc::Remove(0));
                "the manifest on disk reads retired: finish removing the clones".into()
            }
            Manifest::Written => {
                s.proc = Some(Pc::Commit);
                "the retirement written and not committed: commit it".into()
            }
            Manifest::Live => {
                let dirty = s
                    .clones
                    .iter()
                    .enumerate()
                    .any(|(i, c)| !shared(cfg, i) && matches!(c, Member::Present(Some(_))));
                if dirty {
                    s.proc = None;
                    "a member clone holds work no remote has: refused before anything moves".into()
                } else {
                    s.proc = Some(removing_first(cfg));
                    "every check judged".into()
                }
            }
        },
        Pc::Write => {
            s.manifest = Manifest::Written;
            s.proc = Some(Pc::Commit);
            "the retired manifest and the pointer written".into()
        }
        Pc::Commit => {
            s.manifest = Manifest::Committed;
            s.proc = Some(if cfg.mutants.remove_first {
                Pc::Done
            } else {
                Pc::Remove(0)
            });
            "the retirement committed".into()
        }
        Pc::Remove(i) => {
            let ri = i as usize;
            let next = after_remove(cfg, i);
            if shared(cfg, ri) {
                s.proc = Some(next);
                return format!("member {ri}: another project names it: stays");
            }
            match s.clones[ri] {
                Member::Gone => {
                    s.proc = Some(next);
                    format!("member {ri}: already gone")
                }
                Member::Present(Some(_)) if !cfg.mutants.remove_unchecked => {
                    s.proc = None;
                    format!("member {ri}: holds work no remote has: refused, naming it")
                }
                Member::Present(held) => {
                    if held.is_some() {
                        s.lost = true;
                    }
                    s.clones[ri] = Member::Gone;
                    s.proc = Some(next);
                    format!("member {ri}: clone removed")
                }
            }
        }
        Pc::Done => {
            s.proc = None;
            "the project is retired".into()
        }
    }
}

/// What the weave says while no run is live: no clone gone from a project
/// whose committed manifest still names it.
fn incoherent(cfg: &Cfg, s: &S) -> bool {
    s.proc.is_none()
        && s.manifest != Manifest::Committed
        && s.clones
            .iter()
            .enumerate()
            .any(|(i, c)| !shared(cfg, i) && *c == Member::Gone)
}

fn goal(cfg: &Cfg, s: &S) -> bool {
    s.proc.is_none()
        && s.manifest == Manifest::Committed
        && s.clones
            .iter()
            .enumerate()
            .all(|(i, c)| shared(cfg, i) || *c != Member::Present(None))
}

pub struct RetireModel {
    pub cfg: Cfg,
}

impl Model for RetireModel {
    type State = S;

    fn initial(&self) -> Vec<(S, String)> {
        let n = self.cfg.members;
        vec![(
            S {
                manifest: Manifest::Live,
                clones: vec![Member::Present(None); n as usize],
                proc: Some(Pc::Judge),
                next_id: 0,
                lost: false,
                edits_left: self.cfg.edits,
                kills: 0,
            },
            format!("{n} member clone(s), nothing unpublished"),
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
                let mut k = s.clone();
                k.proc = None;
                k.kills += 1;
                out.push((k, "KILL rwv".into()));
            }
            None if !goal(cfg, s) => {
                let mut t = s.clone();
                t.proc = Some(Pc::Judge);
                out.push((t, "operator runs rwv retire again".into()));
            }
            None => {}
        }
        if s.edits_left > 0 {
            for (i, c) in s.clones.iter().enumerate() {
                match c {
                    Member::Present(None) => {
                        let mut t = s.clone();
                        t.clones[i] = Member::Present(Some(t.next_id));
                        t.next_id += 1;
                        t.edits_left -= 1;
                        out.push((t, format!("operator commits in member {i}, unpushed")));
                    }
                    Member::Present(Some(_)) if s.proc.is_none() => {
                        let mut t = s.clone();
                        t.clones[i] = Member::Present(None);
                        t.edits_left -= 1;
                        out.push((t, format!("operator pushes member {i}'s work")));
                    }
                    _ => {}
                }
            }
        }
        out
    }

    fn check(&self, t: &S, label: &str) -> Vec<Violation> {
        let mut v = Vec::new();
        if t.lost {
            v.push(Violation {
                kind: "LOSS",
                key: label.into(),
                recovery: None,
            });
        }
        if incoherent(&self.cfg, t) {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "a member clone removed while the project's committed manifest names it"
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
        if t.proc.is_some() || t.lost || incoherent(&self.cfg, t) {
            return None;
        }
        let mut s = t.clone();
        for c in s.clones.iter_mut() {
            if let Member::Present(Some(_)) = c {
                *c = Member::Present(None);
            }
        }
        let mut n = 0;
        loop {
            if goal(&self.cfg, &s) {
                return Some(Ok(n));
            }
            if n > 40 || s.lost || incoherent(&self.cfg, &s) && s.proc.is_none() && n > 0 {
                return Some(Err(Violation {
                    kind: "RECOVERY-FAILS",
                    key: "running rwv retire again, with the clones' work pushed, does not \
                          finish the retirement"
                        .into(),
                    recovery: None,
                }));
            }
            if s.proc.is_none() {
                s.proc = Some(Pc::Judge);
            }
            step(&self.cfg, &mut s);
            n += 1;
        }
    }

    fn pruned(&self, t: &S) -> bool {
        t.kills > self.cfg.kills
    }

    fn show(&self, s: &S) -> String {
        format!(
            "manifest {:?} clones {:?} proc {:?}",
            s.manifest, s.clones, s.proc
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
