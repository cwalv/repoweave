//! One verb's run of writes in one store, planned from views it read once
//! after its last wait, beside the operator's own commands in the store.
//!
//! The verb holds a store view and a view of checkout A. Each write states
//! what the verb planned it against, the backend compares that with what
//! stands inside the call, and the verb applies the write's effect and the
//! view read after it to what it holds. Its own file write takes A's view
//! away until the commit of that file hands one back.
//!
//! The verb's program: advance A's branch `main`, move the branch `b` no
//! checkout holds, write the integration record naming `b`'s new tip, write
//! the lock file in A, commit it, advance A again. The store view holds the
//! record as the verb last read it; a write whose effect is a record takes
//! the held one away, to be read again when next asked for.
//! Before it reads, it waits (a claim, a lease); the operator may act during
//! the wait and between any two of the verb's steps. Without the read after
//! the wait the verb plans from what it saw before it.

use std::collections::HashSet;

use crate::explore::{Budget, Model, Violation};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Head {
    Main,
    Detached(u8),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Lock {
    Committed,
    Verbs,
    Operators,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct StoreSeen {
    main: u8,
    b: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct CheckoutSeen {
    head: Head,
    files: u8,
    dirty: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Pc {
    Before,
    Waiting,
    Read,
    Advance,
    MoveB,
    WriteRecord,
    WriteLock,
    CommitLock,
    AdvanceAgain,
    Done,
    Refused,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Last {
    Fine,
    WrongWrite,
    SpuriousRefusal,
    ViewDrift,
    Loss,
    OperatorsLockCommitted,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct S {
    parent: Vec<u8>,
    main: u8,
    b: u8,
    head: Head,
    files: u8,
    dirty: bool,
    lock: Lock,
    pc: Pc,
    early: Option<(StoreSeen, CheckoutSeen)>,
    store: Option<StoreSeen>,
    checkout: Option<CheckoutSeen>,
    /// The tip the store's integration record names.
    rec: u8,
    /// The record as the store view holds it; `None` until read, or once a
    /// record write took it away.
    rec_view: Option<u8>,
    foreign_since_wait: bool,
    ops_left: u8,
    last: Last,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub compare: bool,
    pub apply: bool,
    pub reread_after_wait: bool,
    pub ops: u8,
    /// A failed step's effect is not applied to the verb's views.
    pub failed_unapplied: bool,
    /// A record write's effect leaves the store view's held record in place.
    pub record_unforgotten: bool,
}

fn ancestor(s: &S, a: u8, mut b: u8) -> bool {
    loop {
        if a == b {
            return true;
        }
        if b == 0 {
            return false;
        }
        b = s.parent[b as usize];
    }
}

fn new_commit(s: &mut S, parent: u8) -> u8 {
    s.parent.push(parent);
    (s.parent.len() - 1) as u8
}

fn head_tip(s: &S) -> u8 {
    match s.head {
        Head::Main => s.main,
        Head::Detached(c) => c,
    }
}

fn store_now(s: &S) -> StoreSeen {
    StoreSeen {
        main: s.main,
        b: s.b,
    }
}

fn checkout_now(s: &S) -> CheckoutSeen {
    CheckoutSeen {
        head: s.head,
        files: s.files,
        dirty: s.dirty,
    }
}

fn reachable(s: &S) -> HashSet<u8> {
    let mut r = HashSet::new();
    for mut c in [s.main, s.b, head_tip(s)] {
        loop {
            r.insert(c);
            if c == 0 {
                break;
            }
            c = s.parent[c as usize];
        }
    }
    r
}

/// A write of A's branch: it stands where the verb's views say, or the
/// write refuses (with the compare) or acts on what stands (without).
fn a_matches(s: &S, store: StoreSeen, checkout: CheckoutSeen) -> bool {
    s.head == Head::Main
        && checkout.head == Head::Main
        && s.main == store.main
        && s.files == checkout.files
}

fn refuse(t: &mut S) {
    t.pc = Pc::Refused;
    if !t.foreign_since_wait {
        t.last = Last::SpuriousRefusal;
    }
}

fn verb_step(s: &S, cfg: &Cfg) -> Option<(S, String)> {
    let mut t = s.clone();
    let label = format!("verb {:?}", s.pc);
    match s.pc {
        Pc::Before => {
            t.early = Some((store_now(s), checkout_now(s)));
            t.pc = Pc::Waiting;
        }
        Pc::Waiting => {
            t.foreign_since_wait = false;
            t.pc = Pc::Read;
        }
        Pc::Read => {
            let (store, checkout) = if cfg.reread_after_wait {
                (store_now(s), checkout_now(s))
            } else {
                s.early.expect("read before the wait")
            };
            t.store = Some(store);
            t.checkout = Some(checkout);
            t.rec_view = Some(s.rec);
            t.pc = if checkout.head == Head::Main && checkout.files == store.main {
                Pc::Advance
            } else {
                Pc::Done
            };
        }
        Pc::Advance | Pc::AdvanceAgain => {
            let store = s.store.expect("read");
            let checkout = s.checkout.expect("A's view is held");
            let matches = a_matches(s, store, checkout);
            if cfg.compare && !matches {
                refuse(&mut t);
            } else {
                if !matches {
                    t.last = Last::WrongWrite;
                }
                if ancestor(s, head_tip(s), store.main) || !cfg.compare {
                    let to = new_commit(&mut t, store.main);
                    match s.head {
                        Head::Main => t.main = to,
                        Head::Detached(_) => t.head = Head::Detached(to),
                    }
                    t.files = to;
                    if cfg.apply {
                        t.store = Some(StoreSeen { main: to, ..store });
                        t.checkout = Some(checkout_now(&t));
                    }
                }
                t.pc = if s.pc == Pc::Advance {
                    Pc::MoveB
                } else {
                    Pc::Done
                };
            }
        }
        Pc::MoveB => {
            let store = s.store.expect("read");
            if cfg.compare && s.b != store.b {
                refuse(&mut t);
            } else {
                if s.b != store.b {
                    t.last = Last::WrongWrite;
                }
                let to = new_commit(&mut t, store.b);
                t.b = to;
                if cfg.apply {
                    t.store = Some(StoreSeen { b: to, ..store });
                }
                t.pc = Pc::WriteRecord;
            }
        }
        Pc::WriteRecord => {
            let store = s.store.expect("read");
            t.rec = store.b;
            if !cfg.record_unforgotten {
                t.rec_view = None;
            }
            t.pc = Pc::WriteLock;
        }
        Pc::WriteLock => {
            t.lock = Lock::Verbs;
            t.checkout = None;
            t.pc = Pc::CommitLock;
        }
        Pc::CommitLock => {
            let store = s.store.expect("read");
            let on = s.head == Head::Main && s.main == store.main;
            if cfg.compare && !on {
                refuse(&mut t);
            } else {
                if !on {
                    t.last = Last::WrongWrite;
                }
                if s.lock == Lock::Operators {
                    t.last = Last::OperatorsLockCommitted;
                }
                let to = new_commit(&mut t, head_tip(s));
                match s.head {
                    Head::Main => t.main = to,
                    Head::Detached(_) => t.head = Head::Detached(to),
                }
                t.files = to;
                t.lock = Lock::Committed;
                if cfg.apply {
                    t.store = Some(StoreSeen { main: to, ..store });
                }
                t.checkout = Some(checkout_now(&t));
                t.pc = Pc::AdvanceAgain;
            }
        }
        Pc::Done | Pc::Refused => return None,
    }
    Some((t, label))
}

/// The first advance's VCS step fails after it moved `main` and before it
/// wrote A's files, reporting what it wrote. The verb goes on to its next
/// write from its views with that effect applied and A's view read again.
fn failed_advance(s: &S, cfg: &Cfg) -> Option<(S, String)> {
    if s.pc != Pc::Advance {
        return None;
    }
    let store = s.store.expect("read");
    let checkout = s.checkout.expect("A's view is held");
    if !a_matches(s, store, checkout) || !ancestor(s, head_tip(s), store.main) {
        return None;
    }
    let mut t = s.clone();
    let to = new_commit(&mut t, store.main);
    t.main = to;
    if !cfg.failed_unapplied {
        t.store = Some(StoreSeen { main: to, ..store });
        t.checkout = Some(checkout_now(&t));
    }
    t.pc = Pc::MoveB;
    Some((
        t,
        "verb Advance: the step fails after moving main, before A's files; it reports what it wrote".into(),
    ))
}

fn operator(s: &S) -> Vec<(S, String)> {
    let mut out = Vec::new();
    if s.ops_left == 0 {
        return out;
    }
    let mut push = |mut t: S, what: &str| {
        t.ops_left -= 1;
        if !matches!(s.pc, Pc::Before | Pc::Waiting) {
            t.foreign_since_wait = true;
        }
        out.push((t, format!("operator {what}")));
    };
    let mut t = s.clone();
    let c = new_commit(&mut t, head_tip(s));
    match s.head {
        Head::Main => t.main = c,
        Head::Detached(_) => t.head = Head::Detached(c),
    }
    t.files = c;
    t.dirty = false;
    push(t, "commits in A");
    let mut t = s.clone();
    let c = new_commit(&mut t, s.b);
    t.b = c;
    push(t, "commits on b");
    if !s.dirty {
        let mut t = s.clone();
        t.dirty = true;
        push(t, "edits a file in A");
    }
    if s.lock != Lock::Operators {
        let mut t = s.clone();
        t.lock = Lock::Operators;
        push(t, "edits the lock file in A");
    }
    if s.head == Head::Main {
        let mut t = s.clone();
        t.head = Head::Detached(s.main);
        push(t, "detaches A");
    } else if !s.dirty {
        let mut t = s.clone();
        t.head = Head::Main;
        t.files = s.main;
        push(t, "puts A back on main");
    }
    out
}

pub struct ThreadedModel {
    pub cfg: Cfg,
}

impl Model for ThreadedModel {
    type State = S;

    fn budget(&self, s: &S) -> Budget {
        [s.ops_left, 0, 0, 0, 0, 0, 0, 0]
    }

    fn set_budget(&self, s: &mut S, b: Budget) {
        s.ops_left = b[0];
    }

    fn initial(&self) -> Vec<(S, String)> {
        vec![(
            S {
                parent: vec![0],
                main: 0,
                b: 0,
                head: Head::Main,
                files: 0,
                dirty: false,
                lock: Lock::Committed,
                pc: Pc::Before,
                early: None,
                store: None,
                checkout: None,
                rec: 0,
                rec_view: None,
                foreign_since_wait: false,
                ops_left: self.cfg.ops,
                last: Last::Fine,
            },
            "A on main at 0, b at 0".into(),
        )]
    }

    fn successors(&self, s: &S) -> Vec<(S, String)> {
        let mut base = s.clone();
        base.last = Last::Fine;
        let before = reachable(&base);
        let mut out: Vec<(S, String)> = verb_step(&base, &self.cfg)
            .into_iter()
            .chain(failed_advance(&base, &self.cfg))
            .collect();
        for (t, _) in out.iter_mut() {
            if t.last == Last::Fine && before.iter().any(|c| !reachable(t).contains(c)) {
                t.last = Last::Loss;
            }
            if t.last == Last::Fine
                && !t.foreign_since_wait
                && !matches!(t.pc, Pc::Before | Pc::Waiting | Pc::Read | Pc::Refused)
            {
                let drifted = t.store.is_some_and(|v| v != store_now(t))
                    || t.checkout.is_some_and(|v| v != checkout_now(t))
                    || t.rec_view.is_some_and(|v| v != t.rec);
                if drifted {
                    t.last = Last::ViewDrift;
                }
            }
        }
        out.extend(operator(&base));
        out
    }

    fn check(&self, t: &S, _: &str) -> Vec<Violation> {
        let (kind, key) = match t.last {
            Last::Fine => return vec![],
            Last::WrongWrite => ("WRONG-WRITE", "a write on a state other than its view's"),
            Last::SpuriousRefusal => (
                "SPURIOUS-REFUSAL",
                "a write refused with nothing moved since the verb's last wait",
            ),
            Last::ViewDrift => (
                "VIEW-DRIFT",
                "the verb's views differ from the store with nothing moved since its last wait",
            ),
            Last::Loss => ("LOSS", "a verb's write made a commit unreachable"),
            Last::OperatorsLockCommitted => (
                "PARITY-OWN-WRITE",
                "the operator's edit of the file core wrote is committed with it",
            ),
        };
        vec![Violation {
            kind,
            key: key.into(),
            recovery: None,
        }]
    }

    fn terminal(&self, kind: &str) -> bool {
        kind == "LOSS"
    }

    fn counts_against(&self, kind: &str) -> bool {
        kind != "PARITY-OWN-WRITE"
    }

    fn recovery(&self, _: &S) -> Option<Result<usize, Violation>> {
        None
    }

    fn pruned(&self, _: &S) -> bool {
        false
    }

    fn show(&self, s: &S) -> String {
        format!(
            "main={} b={} head={:?} files={} dirty={} lock={:?} pc={:?} store={:?} checkout={:?} rec={} rec_view={:?} foreign={}",
            s.main,
            s.b,
            s.head,
            s.files,
            s.dirty,
            s.lock,
            s.pc,
            s.store,
            s.checkout,
            s.rec,
            s.rec_view,
            s.foreign_since_wait
        )
    }
}
