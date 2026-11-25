//! Two seats landing into one checkout P of one store, beside the
//! operator's own git commands in P. Each seat takes P's hold, reads the
//! view, plans, re-reads and compares, makes the VCS write (a fast-forward
//! that acts on whatever HEAD names when it runs), reads after, and
//! releases.
//!
//! The compare cannot close the window between the re-read and the VCS
//! write: a write there acts on a state the seat did not see, as two git
//! commands racing in one checkout do. Such writes are counted as the guard
//! window's, and only a wrong write outside it is a violation.

use std::collections::HashSet;

use crate::explore::{fingerprint, Budget, Model, Violation};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Head {
    Main,
    Other,
    Detached(u8),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Pc {
    Idle,
    Hold,
    Read,
    Reread,
    Write,
    After,
    Release,
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Seen {
    head: Head,
    tip: u8,
    files: u8,
    dirty: bool,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Seat {
    pc: Pc,
    seen: Option<Seen>,
    target: u8,
    early: Option<Seen>,
    stale_at_reread: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Last {
    Fine,
    WrongInWindow,
    WrongOutsideWindow,
    LostCommit,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct S {
    parent: Vec<u8>,
    main: u8,
    other: Option<u8>,
    head: Head,
    files: u8,
    dirty: bool,
    hold: Option<u8>,
    seats: [Seat; 2],
    ops_left: u8,
    last: Last,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub compare: bool,
    pub reread_after_wait: bool,
    pub ops: u8,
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
        Head::Other => s.other.expect("HEAD on other names an existing branch"),
        Head::Detached(c) => c,
    }
}

fn view(s: &S) -> Seen {
    Seen {
        head: s.head,
        tip: head_tip(s),
        files: s.files,
        dirty: s.dirty,
    }
}

fn reachable(s: &S) -> HashSet<u8> {
    let mut r = HashSet::new();
    for mut c in [Some(s.main), s.other, Some(head_tip(s))]
        .into_iter()
        .flatten()
    {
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

fn move_head_tip(s: &S, t: &mut S, to: u8) {
    match s.head {
        Head::Main => t.main = to,
        Head::Other => t.other = Some(to),
        Head::Detached(_) => t.head = Head::Detached(to),
    }
}

fn seat_moves(s: &S, cfg: &Cfg) -> Vec<(S, String)> {
    let mut out = Vec::new();
    for k in 0..2 {
        let st = &s.seats[k];
        let mut t = s.clone();
        let label = format!("seat {k} {:?}", st.pc);
        match st.pc {
            Pc::Idle => {
                t.seats[k].early = Some(view(s));
                t.seats[k].pc = Pc::Hold;
            }
            Pc::Hold => {
                if s.hold.is_some() {
                    continue;
                }
                t.hold = Some(k as u8);
                t.seats[k].pc = Pc::Read;
            }
            Pc::Read => {
                let v = if cfg.reread_after_wait {
                    view(s)
                } else {
                    st.early.expect("seen before the wait")
                };
                t.seats[k].seen = Some(v);
                if v.head == Head::Main && v.files == v.tip && !v.dirty {
                    let target = new_commit(&mut t, v.tip);
                    t.seats[k].target = target;
                    t.seats[k].pc = Pc::Reread;
                } else {
                    t.seats[k].pc = Pc::Release;
                }
            }
            Pc::Reread => {
                let stale = view(s) != st.seen.expect("read");
                t.seats[k].stale_at_reread = stale;
                t.seats[k].pc = if cfg.compare && stale {
                    Pc::Release
                } else {
                    Pc::Write
                };
            }
            Pc::Write => {
                if view(s) != st.seen.expect("read") {
                    t.last = if st.stale_at_reread {
                        Last::WrongOutsideWindow
                    } else {
                        Last::WrongInWindow
                    };
                }
                if ancestor(s, head_tip(s), st.target) && !s.dirty {
                    move_head_tip(s, &mut t, st.target);
                    t.files = st.target;
                }
                t.seats[k].pc = Pc::After;
            }
            Pc::After => t.seats[k].pc = Pc::Release,
            Pc::Release => {
                t.hold = None;
                t.seats[k].pc = Pc::Done;
            }
            Pc::Done => continue,
        }
        out.push((t, label));
    }
    out
}

fn operator(s: &S) -> Vec<(S, String)> {
    let mut out = Vec::new();
    if s.ops_left == 0 {
        return out;
    }
    let tip = head_tip(s);
    let mut t = s.clone();
    let c = new_commit(&mut t, tip);
    move_head_tip(s, &mut t, c);
    t.files = c;
    t.ops_left -= 1;
    out.push((t, "operator commits".into()));
    if s.other.is_none() {
        let mut t = s.clone();
        t.other = Some(tip);
        t.head = Head::Other;
        t.ops_left -= 1;
        out.push((t, "operator switches to a new branch".into()));
    }
    if !s.dirty {
        let mut t = s.clone();
        t.dirty = true;
        t.ops_left -= 1;
        out.push((t, "operator edits".into()));
    }
    if !matches!(s.head, Head::Detached(_)) {
        let mut t = s.clone();
        t.head = Head::Detached(tip);
        t.ops_left -= 1;
        out.push((t, "operator detaches HEAD".into()));
    }
    if s.head != Head::Main && !s.dirty {
        let mut t = s.clone();
        t.head = Head::Main;
        t.files = s.main;
        t.ops_left -= 1;
        out.push((t, "operator switches back to main".into()));
    }
    out
}

pub struct SeatsModel {
    pub cfg: Cfg,
}

impl Model for SeatsModel {
    type State = S;

    fn canonical(&self, s: &mut S) {
        if fingerprint(&s.seats[1]) < fingerprint(&s.seats[0]) {
            s.seats.swap(0, 1);
            s.hold = s.hold.map(|h| 1 - h);
        }
    }

    fn budget(&self, s: &S) -> Budget {
        [s.ops_left, 0, 0, 0, 0, 0, 0, 0]
    }

    fn set_budget(&self, s: &mut S, b: Budget) {
        s.ops_left = b[0];
    }

    fn initial(&self) -> Vec<(S, String)> {
        let seat = Seat {
            pc: Pc::Idle,
            seen: None,
            target: 0,
            early: None,
            stale_at_reread: false,
        };
        vec![(
            S {
                parent: vec![0],
                main: 0,
                other: None,
                head: Head::Main,
                files: 0,
                dirty: false,
                hold: None,
                seats: [seat.clone(), seat],
                ops_left: self.cfg.ops,
                last: Last::Fine,
            },
            "two seats, P on main".into(),
        )]
    }

    fn successors(&self, s: &S) -> Vec<(S, String)> {
        let mut base = s.clone();
        base.last = Last::Fine;
        let before = reachable(&base);
        let mut out = seat_moves(&base, &self.cfg);
        for (t, _) in out.iter_mut() {
            if t.last == Last::Fine && before.iter().any(|c| !reachable(t).contains(c)) {
                t.last = Last::LostCommit;
            }
        }
        out.extend(operator(&base));
        out
    }

    fn check(&self, t: &S, _: &str) -> Vec<Violation> {
        let (kind, key) = match t.last {
            Last::Fine => return vec![],
            Last::WrongInWindow => (
                "PARITY-GUARD-WINDOW",
                "a write between the compare and the VCS write",
            ),
            Last::WrongOutsideWindow => ("WRONG-WRITE", "a write on a state the seat saw change"),
            Last::LostCommit => ("LOSS", "a seat's write made a commit unreachable"),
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
        kind != "PARITY-GUARD-WINDOW"
    }

    fn recovery(&self, _: &S) -> Option<Result<usize, Violation>> {
        None
    }

    fn pruned(&self, _: &S) -> bool {
        false
    }

    fn show(&self, s: &S) -> String {
        format!(
            "main {} other {:?} HEAD {:?} files {} dirty {} hold {:?} seats {:?}",
            s.main,
            s.other,
            s.head,
            s.files,
            s.dirty,
            s.hold,
            s.seats.iter().map(|x| x.pc).collect::<Vec<_>>()
        )
    }
}
