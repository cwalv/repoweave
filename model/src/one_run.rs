//! A seat S whose record lands into T takes another branch X in for one run
//! (`rwv sync --target X`), beside X's work, T's moves, X's landing into T
//! (a fast-forward, or a rebase that resolves conflicts, so what lands is no
//! copy of what S holds), a landing killed once it landed and aborted, X's
//! retire, S's own work, and S's plain sync. One repo, linear history.
//!
//! A commit carries a piece of work and a variant: a replay that resolved
//! conflicts writes a new variant, and a rebase drops a commit only where the
//! branch it replays onto holds the same work in the same variant, as git's
//! patch-equivalence does. The one-run take records X's tip; the landing
//! stamps it with the tip it left; S's sync, plain or of X again, takes the
//! recorded tip as base where the branch it takes in still holds the stamped
//! tip, and refuses while it does not.
//!
//! Checked on every state: S never loses its own work, nor X's work while T
//! lacks it (`LOSS`); S never holds one piece of work twice, as a replay of an
//! old copy onto the copy that landed makes it (`WRONG-WRITE`); S's took-in
//! record names only a commit T held (`RECORD-UNTRUTHFUL`).

use std::collections::BTreeSet;

use crate::explore::{Budget, Model, Violation};

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// A one-run take records nothing.
    pub no_take: bool,
    /// A one-run take is written as the took-in record.
    pub take_as_took_in: bool,
    /// A stamp counts whether or not T still holds the tip it names.
    pub stamp_unchecked: bool,
    /// The plain sync carries beyond the taken tip whether or not X landed.
    pub carry_unlanded: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub steps: u8,
    pub mutants: Mutants,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Owner {
    T,
    X,
    S,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Commit {
    parent: u8,
    work: (Owner, u8),
    variant: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Take {
    tip: u8,
    stamp: Option<u8>,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct St {
    commits: Vec<Commit>,
    t: u8,
    x: Option<u8>,
    s: u8,
    took_in: u8,
    take: Option<Take>,
    /// Every work S has held of its own.
    own: BTreeSet<u8>,
    /// Every work of X's S has taken in.
    taken: BTreeSet<u8>,
    /// Every commit T's tip has been.
    t_was: BTreeSet<u8>,
    next_work: u8,
    steps: u8,
    refused: bool,
}

fn ancestor(s: &St, a: u8, mut b: u8) -> bool {
    loop {
        if a == b {
            return true;
        }
        if b == 0 {
            return false;
        }
        b = s.commits[b as usize].parent;
    }
}

fn chain(s: &St, mut c: u8) -> Vec<u8> {
    let mut out = vec![c];
    while c != 0 {
        c = s.commits[c as usize].parent;
        out.push(c);
    }
    out
}

fn add(s: &mut St, parent: u8, work: (Owner, u8), variant: u8) -> u8 {
    s.commits.push(Commit {
        parent,
        work,
        variant,
    });
    (s.commits.len() - 1) as u8
}

fn fresh(s: &mut St, owner: Owner, parent: u8) -> u8 {
    let w = s.next_work;
    s.next_work += 1;
    add(s, parent, (owner, w), 0)
}

/// The commits of `from`'s chain `onto`'s does not reach, oldest first.
fn beyond(s: &St, from: u8, base: u8) -> Vec<u8> {
    let mut out: Vec<u8> = chain(s, from)
        .into_iter()
        .take_while(|c| !ancestor(s, *c, base))
        .collect();
    out.reverse();
    out
}

/// Replay `commits` onto `onto`, each as the same work in `variant`'s, or
/// its own where `variant` is `None`, dropping those `onto` holds alike.
fn replay(s: &mut St, commits: &[u8], onto: u8, variant: Option<u8>) -> u8 {
    let held: BTreeSet<((Owner, u8), u8)> = chain(s, onto)
        .into_iter()
        .map(|c| (s.commits[c as usize].work, s.commits[c as usize].variant))
        .collect();
    let mut tip = onto;
    for &c in commits {
        let Commit {
            work, variant: v, ..
        } = s.commits[c as usize];
        if held.contains(&(work, v)) {
            continue;
        }
        tip = add(s, tip, work, variant.unwrap_or(v));
    }
    tip
}

fn merge_base(s: &St, a: u8, b: u8) -> u8 {
    chain(s, a)
        .into_iter()
        .find(|c| ancestor(s, *c, b))
        .expect("commit 0 is every commit's ancestor")
}

fn works(s: &St, tip: u8) -> Vec<(Owner, u8)> {
    chain(s, tip)
        .into_iter()
        .filter(|c| *c != 0)
        .map(|c| s.commits[c as usize].work)
        .collect()
}

pub struct OneRunModel {
    pub cfg: Cfg,
}

impl OneRunModel {
    /// Whether `onto` holds the landing `take`'s stamp names.
    fn landed(&self, s: &St, take: &Take, onto: u8) -> bool {
        match take.stamp {
            Some(tip) => self.cfg.mutants.stamp_unchecked || ancestor(s, tip, onto),
            None => false,
        }
    }

    /// What S's take says of its work against `onto`: the base its own work
    /// begins above, or `Err` where the sync refuses.
    fn judged(&self, s: &St, onto: u8) -> Result<Option<u8>, ()> {
        match s.take {
            Some(take) if ancestor(s, take.tip, s.s) && !ancestor(s, take.tip, onto) => {
                if !self.landed(s, &take, onto) && !self.cfg.mutants.carry_unlanded {
                    return Err(());
                }
                Ok(Some(take.tip))
            }
            _ => Ok(None),
        }
    }

    fn plain_sync(&self, s: &St) -> St {
        let mut t = s.clone();
        let Ok(carry_base) = self.judged(s, s.t) else {
            t.refused = true;
            return t;
        };
        let carry_base = match (carry_base, ancestor(s, s.took_in, s.t)) {
            (base, true) => base,
            (Some(base), false) => Some(if ancestor(s, s.took_in, base) {
                base
            } else {
                s.took_in
            }),
            (None, false) => Some(s.took_in),
        };
        let base = carry_base.unwrap_or_else(|| merge_base(s, s.s, s.t));
        let commits = beyond(s, s.s, base);
        t.s = replay(&mut t, &commits, s.t, None);
        t.took_in = s.t;
        if let Some(take) = t.take {
            if !ancestor(&t, take.tip, t.s) || ancestor(&t, take.tip, t.t) {
                t.take = None;
            }
        }
        t
    }

    fn take_x(&self, s: &St, x: u8) -> St {
        let mut t = s.clone();
        let Ok(carry_base) = self.judged(s, x) else {
            t.refused = true;
            return t;
        };
        let base = carry_base.unwrap_or_else(|| merge_base(s, s.s, x));
        let commits = beyond(s, s.s, base);
        t.s = replay(&mut t, &commits, x, None);
        t.taken.extend(
            works(&t, x)
                .into_iter()
                .filter(|w| w.0 == Owner::X)
                .map(|w| w.1),
        );
        if self.cfg.mutants.take_as_took_in {
            t.took_in = x;
        } else if !self.cfg.mutants.no_take {
            t.take = Some(Take {
                tip: x,
                stamp: None,
            });
        }
        t
    }

    /// X lands into T: a fast-forward where T has not moved since X forked,
    /// else a rebase that resolves conflicts. With `abort`, it is killed once
    /// it landed and aborted: what it stamped stays, T and X are put back.
    fn land_x(&self, s: &St, x: u8, abort: bool) -> St {
        let mut t = s.clone();
        let landed = if ancestor(s, s.t, x) {
            x
        } else {
            let base = merge_base(s, x, s.t);
            let commits = beyond(s, x, base);
            let variant = t.commits.len() as u8;
            replay(&mut t, &commits, s.t, Some(variant))
        };
        if let Some(take) = t.take.as_mut() {
            take.stamp = Some(landed);
        }
        if !abort {
            t.t = landed;
            t.x = Some(landed);
            t.t_was.insert(landed);
        }
        t
    }
}

impl Model for OneRunModel {
    type State = St;

    fn initial(&self) -> Vec<(St, String)> {
        let root = Commit {
            parent: 0,
            work: (Owner::T, 0),
            variant: 0,
        };
        vec![(
            St {
                commits: vec![root],
                t: 0,
                x: Some(0),
                s: 0,
                took_in: 0,
                take: None,
                own: BTreeSet::new(),
                taken: BTreeSet::new(),
                t_was: BTreeSet::from([0]),
                next_work: 1,
                steps: self.cfg.steps,
                refused: false,
            },
            "T, X and S at one commit".into(),
        )]
    }

    fn successors(&self, s: &St) -> Vec<(St, String)> {
        let mut out = Vec::new();
        if s.steps == 0 {
            return out;
        }
        let mut base = s.clone();
        base.steps -= 1;
        base.refused = false;
        let s = &base;
        {
            let mut t = s.clone();
            t.t = fresh(&mut t, Owner::T, s.t);
            t.t_was.insert(t.t);
            out.push((t, "T moves".into()));
        }
        {
            let mut t = s.clone();
            t.s = fresh(&mut t, Owner::S, s.s);
            let w = t.commits[t.s as usize].work.1;
            t.own.insert(w);
            out.push((t, "S commits".into()));
        }
        if let Some(x) = s.x {
            let mut t = s.clone();
            t.x = Some(fresh(&mut t, Owner::X, x));
            out.push((t, "X commits".into()));
            out.push((self.take_x(s, x), "S: sync --target X".into()));
            if !ancestor(s, x, s.t) {
                out.push((self.land_x(s, x, false), "X lands into T".into()));
                out.push((
                    self.land_x(s, x, true),
                    "X lands into T, killed once landed, aborted".into(),
                ));
            } else {
                let mut t = s.clone();
                t.x = None;
                out.push((t, "X retires".into()));
            }
        }
        out.push((self.plain_sync(s), "S: sync".into()));
        out
    }

    fn check(&self, t: &St, _: &str) -> Vec<Violation> {
        let mut found = Vec::new();
        let held = works(t, t.s);
        let on_t = works(t, t.t);
        for w in &t.own {
            if !held.contains(&(Owner::S, *w)) {
                found.push(Violation {
                    kind: "LOSS",
                    key: "S lost work of its own".into(),
                    recovery: None,
                });
            }
        }
        let mut seen = BTreeSet::new();
        for w in &held {
            if !seen.insert(*w) {
                found.push(Violation {
                    kind: "WRONG-WRITE",
                    key: "S holds a piece of work twice: an old copy replayed onto what landed"
                        .into(),
                    recovery: None,
                });
            }
        }
        for w in &t.taken {
            let w = (Owner::X, *w);
            if !on_t.contains(&w) && !held.contains(&w) {
                found.push(Violation {
                    kind: "LOSS",
                    key: "S dropped X's work T lacks".into(),
                    recovery: None,
                });
            }
        }
        if !t.t_was.iter().any(|c| *c == t.took_in) {
            found.push(Violation {
                kind: "RECORD-UNTRUTHFUL",
                key: "S's took-in record names a commit T never was".into(),
                recovery: None,
            });
        }
        found.dedup_by(|a, b| a.kind == b.kind && a.key == b.key);
        found
    }

    fn terminal(&self, _: &str) -> bool {
        true
    }

    fn recovery(&self, _: &St) -> Option<Result<usize, Violation>> {
        None
    }

    fn pruned(&self, _: &St) -> bool {
        false
    }

    fn budget(&self, s: &St) -> Budget {
        [s.steps, 0, 0, 0, 0, 0, 0, 0]
    }

    fn set_budget(&self, s: &mut St, b: Budget) {
        s.steps = b[0];
    }

    fn show(&self, s: &St) -> String {
        format!(
            "T {} X {:?} S {} took-in {} take {:?} S holds {:?}{}",
            s.t,
            s.x,
            s.s,
            s.took_in,
            s.take,
            works(s, s.s),
            if s.refused { " (refused)" } else { "" }
        )
    }
}
