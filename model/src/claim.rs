//! The landing claim on one target: a holder landing H, which writes its op
//! record, takes the claim by an exclusive create and holds an advisory lock
//! on the claim file for as long as its process runs, works (its record
//! changing, or stalling for as long as the scheduler likes), then releases
//! the claim and drops its record; and waiters, each trying the create and,
//! where a claim stands, judging it. A claim whose op is recorded is never
//! taken from it: while a process holds its lock the waiter waits however
//! long it takes, and otherwise it waits while the record changes and up to
//! its budget past the last change, then refuses naming the op's exits. A
//! claim whose op is recorded nowhere is dead, and a waiter takes it over by
//! a removal that names the bytes it read, unless a process holds the claim
//! file's lock: the lock is the stronger evidence, and a locked claim is
//! waited on whatever its record says. Another handle may hold the claim
//! file open at any time, and while it does a removal leaves the name
//! standing (Windows' delete-pending, usually brief): a takeover whose
//! removal left the name reading as the dead claim backs off and removes
//! again, while it still reads so, each try spending a retry budget of its
//! own (`CLAIM_WAIT` from the first removal), and once that is spent
//! refuses claim-left-standing, naming the file; a name that reads as
//! something else ends the retries, and the take tries again. A holder that does not get its
//! lock within the budget runs unlocked, judged by its record alone. H is
//! killed at any step, or stops
//! on a conflict, either way leaving its record and claim with its lock
//! released by the kernel.

use crate::explore::{Budget, Model, Violation};

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// The rule before the lock: a holder whose record shows no progress for
    /// the budget is refused, whatever process runs it.
    pub progress_budget: bool,
    /// A claim whose op's record stands but whose process is gone is taken
    /// over as dead.
    pub takeover_with_record: bool,
    /// A claim whose op is recorded nowhere is waited on as a live one.
    pub dead_waited_on: bool,
    /// The takeover removes the claim without comparing it with the one read.
    pub blind_takeover: bool,
    /// A takeover whose removal left the name standing tries again at once,
    /// spending none of its retry budget.
    pub unbounded_retry: bool,
    /// A takeover whose removal left the name standing refuses at once,
    /// its retry budget unspent.
    pub refuse_first: bool,
    /// A retried removal goes on reading the name as standing after the
    /// handle holding it open has closed.
    pub retry_stale: bool,
    /// A takeover refuses as soon as the name it removed cannot be read,
    /// its retry budget unspent.
    pub refuse_unreadable: bool,
    /// A claim whose op is recorded nowhere is dead though a process holds
    /// its lock.
    pub record_over_lock: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub waiters: u8,
    pub budget: u8,
    pub progress: u8,
    pub kills: u8,
    /// The filesystem holds no advisory locks: the record's progress alone
    /// is judged.
    pub no_locks: bool,
    /// The target starts with a dead claim: H's claim stands with its
    /// record gone and no process running it.
    pub dead_claim: bool,
    /// How often another handle opens the claim file and later closes it.
    pub pins: u8,
    /// H's record goes missing while H runs holding its lock (read failing,
    /// removed by hand).
    pub record_loss: bool,
    pub mutants: Mutants,
}

const H: usize = 0;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Hpc {
    Record,
    Create,
    Lock,
    Work,
    Release,
    Drop,
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Wpc {
    Try,
    Wait,
    /// Judged the claim naming this op dead; its removal is next.
    TakeOver(u8),
    /// Removed the dead claim; the create is next.
    Removed,
    /// The removal left the name standing: refused naming the file.
    RefusedStanding,
    Holds,
    Refused,
}

/// What a retry of a removal sees: the pin, whether the name reads, the pins
/// to come, the claim, and the removal's retry budget.
type Moment = (bool, bool, u8, Option<u8>, Option<u8>);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Waiter {
    pc: Wpc,
    /// The holder and its record's progress as last seen.
    seen: Option<(u8, u8)>,
    left: u8,
    /// This waiter's removal left the name standing, and nothing has moved
    /// since: the pin and the claim are as they were.
    fruitless: Option<Moment>,
    /// The removal's own retry budget, `CLAIM_WAIT` from its first try:
    /// set when a removal leaves the name reading as the dead claim.
    rm_left: Option<u8>,
    /// This waiter backed off from a removal that left the name standing.
    retried: bool,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    claim: Option<u8>,
    /// Each op whose record stands, H's first.
    records: Vec<bool>,
    lock: Option<u8>,
    h: Hpc,
    h_alive: bool,
    h_progress: u8,
    waiters: Vec<Waiter>,
    kills: u8,
    progress_left: u8,
    wrong: Option<&'static str>,
    spurious: Option<&'static str>,
    /// Another handle holds the claim file open: a removal leaves its name.
    pinned: bool,
    /// The name left standing cannot be read (a sharing violation, a partial
    /// or garbled file): the retry reads it as it reads the dead claim.
    unreadable: bool,
    pins_left: u8,
    record_lost: bool,
    /// A waiter tried again after a removal that left the name standing,
    /// spending nothing and nothing else having changed since.
    spun: bool,
}

fn holding(s: &S) -> usize {
    let h = s.h_alive && matches!(s.h, Hpc::Lock | Hpc::Work | Hpc::Release) && s.claim == Some(0);
    let w = s.waiters.iter().filter(|w| w.pc == Wpc::Holds).count();
    usize::from(h) + w
}

fn me(i: usize) -> u8 {
    (i + 1) as u8
}

fn h_step(cfg: &Cfg, s: &mut S) -> Option<String> {
    if !s.h_alive {
        return None;
    }
    Some(match s.h {
        Hpc::Record => {
            s.records[H] = true;
            s.h = Hpc::Create;
            "H: its op record written".into()
        }
        Hpc::Create => {
            if s.claim.is_some() {
                return None;
            }
            s.claim = Some(0);
            s.h = Hpc::Lock;
            "H: the claim created".into()
        }
        Hpc::Lock => {
            if !cfg.no_locks {
                s.lock = Some(0);
            }
            s.h = Hpc::Work;
            "H: the claim file locked while H runs".into()
        }
        Hpc::Work => {
            s.h = Hpc::Release;
            "H: its work done".into()
        }
        Hpc::Release => {
            if s.claim == Some(0) && !s.pinned {
                s.claim = None;
            }
            s.lock = None;
            s.h = Hpc::Drop;
            "H: the claim released".into()
        }
        Hpc::Drop => {
            s.records[H] = false;
            s.h = Hpc::Done;
            "H: its record dropped".into()
        }
        Hpc::Done => return None,
    })
}

fn w_step(cfg: &Cfg, s: &mut S, i: usize) -> Option<String> {
    let w = s.waiters[i];
    let mine = me(i);
    Some(match w.pc {
        Wpc::Try => match s.claim {
            None => {
                s.claim = Some(mine);
                s.records[mine as usize] = true;
                s.waiters[i].pc = Wpc::Holds;
                format!("W{i}: the claim created")
            }
            Some(c) => {
                let fresh = Some((c, s.h_progress));
                let ww = &mut s.waiters[i];
                if ww.seen != fresh {
                    ww.seen = fresh;
                    ww.left = cfg.budget;
                }
                ww.pc = Wpc::Wait;
                format!("W{i}: a claim stands: judge it")
            }
        },
        Wpc::Wait => {
            let Some(c) = s.claim else {
                s.waiters[i].pc = Wpc::Try;
                return Some(format!("W{i}: the claim is gone: try again"));
            };
            let recorded = s.records[c as usize];
            let runs = s.lock == Some(c);
            let dead = (!recorded && (!runs || cfg.mutants.record_over_lock))
                || cfg.mutants.takeover_with_record && !runs;
            if dead && !cfg.mutants.dead_waited_on {
                if recorded {
                    s.wrong = Some("a claim was taken from an op whose record stands");
                }
                if runs {
                    s.wrong = Some("a claim was taken from a process holding its lock");
                }
                s.waiters[i].pc = Wpc::TakeOver(c);
                return Some(format!("W{i}: the claim of op {c} judged dead"));
            }
            let fresh = Some((c, s.h_progress));
            let held_open = runs && !cfg.mutants.progress_budget;
            let ww = &mut s.waiters[i];
            if held_open || ww.seen != fresh {
                ww.seen = fresh;
                ww.left = cfg.budget;
                return Some(format!("W{i}: the holder runs or changed: wait"));
            }
            if ww.left > 0 {
                ww.left -= 1;
                return Some(format!("W{i}: no progress seen: wait"));
            }
            ww.pc = Wpc::Refused;
            if runs && s.h_alive {
                s.spurious = Some("a waiter refused a holder whose process runs");
            }
            if !recorded {
                s.spurious = Some("a waiter refused a claim no op is recorded for");
            }
            format!("W{i}: refused, naming the holder's exits")
        }
        Wpc::TakeOver(c) => {
            let stands = s.pinned || cfg.mutants.retry_stale && s.waiters[i].retried;
            if (s.claim == Some(c) || cfg.mutants.blind_takeover) && stands && s.claim.is_some() {
                let now = (
                    s.pinned,
                    s.unreadable,
                    s.pins_left,
                    s.claim,
                    s.waiters[i].rm_left,
                );
                if s.waiters[i].fruitless == Some(now) {
                    s.spun = true;
                }
                s.waiters[i].fruitless = Some(now);
                let w = &mut s.waiters[i];
                let left = *w.rm_left.get_or_insert(cfg.budget);
                if cfg.mutants.unbounded_retry {
                    format!("W{i}: the removal left the name standing: try again at once")
                } else if left > 0
                    && !cfg.mutants.refuse_first
                    && !(cfg.mutants.refuse_unreadable && s.unreadable)
                {
                    w.rm_left = Some(left - 1);
                    w.retried = true;
                    format!("W{i}: the removal left the name reading as the dead claim: back off and remove again")
                } else {
                    if left > 0 {
                        s.spurious = Some(
                            "a takeover refused claim-left-standing with its retry budget unspent",
                        );
                    }
                    if !s.pinned {
                        s.spurious = Some(
                            "a takeover refused claim-left-standing though no handle holds the file open",
                        );
                    }
                    s.waiters[i].pc = Wpc::RefusedStanding;
                    format!("W{i}: the removal left the name standing past the budget: refused claim-left-standing")
                }
            } else if s.claim == Some(c) || cfg.mutants.blind_takeover {
                s.claim = None;
                s.waiters[i].rm_left = None;
                s.waiters[i].pc = Wpc::Removed;
                format!("W{i}: the dead claim removed")
            } else {
                s.waiters[i].rm_left = None;
                s.waiters[i].pc = Wpc::Try;
                format!("W{i}: the claim changed since it was read: try again")
            }
        }
        Wpc::Removed => {
            if s.claim.is_none() {
                s.claim = Some(mine);
                s.records[mine as usize] = true;
                s.waiters[i].pc = Wpc::Holds;
                format!("W{i}: the claim created")
            } else {
                s.waiters[i].pc = Wpc::Try;
                format!("W{i}: another took it first: try again")
            }
        }
        Wpc::Holds | Wpc::Refused | Wpc::RefusedStanding => return None,
    })
}

pub struct ClaimModel {
    pub cfg: Cfg,
}

impl Model for ClaimModel {
    type State = S;

    fn initial(&self) -> Vec<(S, String)> {
        let cfg = &self.cfg;
        let n = cfg.waiters.clamp(1, 2) as usize;
        let mut s = S {
            claim: None,
            records: vec![false; n + 1],
            lock: None,
            h: Hpc::Record,
            h_alive: true,
            h_progress: 0,
            waiters: vec![
                Waiter {
                    pc: Wpc::Try,
                    seen: None,
                    left: cfg.budget,
                    fruitless: None,
                    retried: false,
                    rm_left: None,
                };
                n
            ],
            kills: 0,
            progress_left: cfg.progress,
            wrong: None,
            spurious: None,
            pinned: false,
            unreadable: false,
            pins_left: cfg.pins,
            record_lost: false,
            spun: false,
        };
        if cfg.dead_claim {
            s.claim = Some(0);
            s.h = Hpc::Done;
            s.h_alive = false;
        }
        vec![(
            s,
            format!(
                "H and {n} waiter(s){}",
                if cfg.dead_claim {
                    ", a dead claim standing"
                } else {
                    ""
                }
            ),
        )]
    }

    fn successors(&self, s: &S) -> Vec<(S, String)> {
        let cfg = &self.cfg;
        let mut out = Vec::new();
        let mut t = s.clone();
        if let Some(l) = h_step(cfg, &mut t) {
            out.push((t, l));
        }
        if s.h_alive && s.h == Hpc::Lock && !cfg.no_locks {
            let mut t = s.clone();
            t.h = Hpc::Work;
            out.push((
                t,
                "H: the lock not had within the budget: it runs unlocked".into(),
            ));
        }
        if s.h_alive && s.h == Hpc::Work && s.progress_left > 0 {
            let mut t = s.clone();
            t.h_progress += 1;
            t.progress_left -= 1;
            out.push((t, "H: its record changes".into()));
        }
        if s.h_alive && !matches!(s.h, Hpc::Done) {
            if s.kills < cfg.kills {
                let mut t = s.clone();
                t.h_alive = false;
                t.kills += 1;
                if t.lock == Some(0) {
                    t.lock = None;
                }
                out.push((t, "KILL H: its lock released by the kernel".into()));
            }
            if s.h == Hpc::Work {
                let mut t = s.clone();
                t.h_alive = false;
                t.lock = None;
                out.push((
                    t,
                    "H stops on a conflict: its record and claim stand".into(),
                ));
            }
        }
        if s.pinned {
            let mut t = s.clone();
            t.pinned = false;
            t.unreadable = false;
            out.push((t, "the other handle closes the claim file".into()));
            let mut t = s.clone();
            t.unreadable = !s.unreadable;
            out.push((
                t,
                if s.unreadable {
                    "the name left standing reads again as the dead claim".into()
                } else {
                    "the name left standing cannot be read".into()
                },
            ));
        } else if s.pins_left > 0 && s.claim.is_some() {
            let mut t = s.clone();
            t.pinned = true;
            t.pins_left -= 1;
            out.push((t, "another handle opens the claim file".into()));
        }
        if cfg.record_loss && !s.record_lost && s.h_alive && s.lock == Some(0) && s.records[H] {
            let mut t = s.clone();
            t.records[H] = false;
            t.record_lost = true;
            out.push((
                t,
                "H's record goes missing while H runs holding its lock".into(),
            ));
        }
        for i in 0..s.waiters.len() {
            let mut t = s.clone();
            if let Some(l) = w_step(cfg, &mut t, i) {
                out.push((t, l));
            }
        }
        out
    }

    fn check(&self, t: &S, _: &str) -> Vec<Violation> {
        let mut v = Vec::new();
        if holding(t) > 1 {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "two landings hold the target".into(),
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
        if t.spun {
            v.push(Violation {
                kind: "LIVENESS",
                key: "a takeover tried again after a removal that left the name standing, \
                      nothing having changed: it spins"
                    .into(),
                recovery: None,
            });
        }
        if let Some(w) = t.spurious {
            v.push(Violation {
                kind: "SPURIOUS-REFUSAL",
                key: w.into(),
                recovery: None,
            });
        }
        v
    }

    fn terminal(&self, _: &str) -> bool {
        true
    }

    fn recovery(&self, _: &S) -> Option<Result<usize, Violation>> {
        None
    }

    fn pruned(&self, _: &S) -> bool {
        false
    }

    fn show(&self, s: &S) -> String {
        format!(
            "claim {:?} records {:?} lock {:?} h {:?} alive {} waiters {:?}",
            s.claim, s.records, s.lock, s.h, s.h_alive, s.waiters
        )
    }

    fn budget(&self, s: &S) -> Budget {
        [
            self.cfg.kills.saturating_sub(s.kills),
            s.progress_left,
            s.pins_left,
            0,
            0,
            0,
            0,
            0,
        ]
    }

    fn set_budget(&self, s: &mut S, b: Budget) {
        s.kills = self.cfg.kills - b[0];
        s.progress_left = b[1];
        s.pins_left = b[2];
    }
}
