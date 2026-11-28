//! `LinkedCheckouts::create_checkout` and `remove_checkout`: the bracket in
//! the store's shared state (marker and hold keyed by the registration),
//! the one git process each runs (`worktree add`: the registration, then the
//! files; `worktree remove`: the files, then the registration), kills
//! between and inside their steps, a kill of rwv alone that leaves that git
//! running, and `LinkedCheckouts::recover`.
//!
//! The operator edits files in the checkout's directory and commits there on
//! a detached HEAD (a commit only that HEAD reaches) before, during
//! (`--concurrent`) and after the call. Removing the registration ends
//! that HEAD, so its commits count as present only while the registration
//! stands. A write the live call or its git makes on a state that changed
//! after its compare is the guard window's (PARITY with `git worktree
//! remove --force` and a racing editor); a write `recover` makes after a
//! kill is not, since nothing the operator saw was running then.

use std::collections::BTreeSet;

use crate::content::{content, ids, Commit, C, P};
use crate::explore::{Budget, Model, Renaming, Violation};
use crate::tables::{self, Operation};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Op {
    Create,
    Remove,
}

impl Op {
    pub fn parse(s: &str) -> Option<Op> {
        Some(match s {
            "create" => Op::Create,
            "remove" => Op::Remove,
            _ => return None,
        })
    }

    pub fn operation(self) -> Operation {
        match self {
            Op::Create => Operation::CreateCheckout,
            Op::Remove => Operation::RemoveCheckout,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// `recover` finishes as the table's first text worded it: create
    /// repopulates with a reset that overwrites, remove deletes whatever
    /// stands.
    pub finish_overwrites: bool,
    pub no_group_rule: bool,
    /// `recover` of a removal goes on when HEAD moved after the kill.
    pub recover_ignores_moved: bool,
    /// The removal backs nothing up before its marker.
    pub no_keep_first: bool,
    /// A create unmarks without comparing the files it placed to the
    /// record.
    pub placed_unverified: bool,
    /// A create's live verify writes a path unlike the record again with
    /// nothing kept first.
    pub verify_unkept: bool,
}

/// How a create fills its files: by writing every one, or by placing what
/// other checkouts of the store hold first and writing the rest, where a
/// placed file may not hold the record's bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    Written,
    Placed,
    PlacedMismatch,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub op: Op,
    pub concurrent: bool,
    pub edits: u8,
    pub commits: u8,
    pub kills: u8,
    pub consent: bool,
    pub placement: Placement,
    pub mutants: Mutants,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Pc {
    Start,
    Keep,
    Mark,
    Register,
    Place(u8),
    Files(u8),
    VerifyKeep,
    Verify(u8),
    Deregister,
    Result,
    Unmark,
    RecoverMarked,
    Recover,
    Abandon,
}

/// The table step each program counter runs for an operation.
pub fn table_step(op: Op, pc: Pc) -> Option<&'static str> {
    match (op, pc) {
        (Op::Remove, Pc::Keep) => Some("K"),
        (_, Pc::Mark) => Some("M"),
        (
            Op::Create,
            Pc::Register | Pc::Place(_) | Pc::Files(_) | Pc::VerifyKeep | Pc::Verify(_),
        ) => Some("W1"),
        (Op::Remove, Pc::Files(_) | Pc::Deregister) => Some("W1"),
        (Op::Remove, Pc::Place(_) | Pc::VerifyKeep | Pc::Verify(_)) => None,
        (_, Pc::Result) => Some("R"),
        (_, Pc::Unmark) => Some("U"),
        (Op::Create, Pc::Keep | Pc::Deregister) | (Op::Remove, Pc::Register) => None,
        (Op::Create | Op::Remove, Pc::Start | Pc::RecoverMarked | Pc::Recover | Pc::Abandon) => {
            None
        }
    }
}

fn git_process(op: Op, pc: Pc) -> bool {
    matches!(
        (op, pc),
        (Op::Create, Pc::Register | Pc::Files(_)) | (Op::Remove, Pc::Files(_) | Pc::Deregister)
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Verb {
    Run,
    Recover,
    Abandon,
    LeftRunningGit,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Proc {
    verb: Verb,
    pc: Pc,
    /// HEAD as this call last compared it: what a commit only HEAD reaches
    /// is judged against when the registration goes.
    head: u8,
}

/// What the marker records at its start: the directory's files and HEAD as
/// the call's compare (and, for a removal, its keep-first restore point) saw them.
#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Start {
    files: [C; P],
    head: u8,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    reg: bool,
    dir: Option<[C; P]>,
    head: u8,
    unreached: BTreeSet<u8>,
    seen: Start,
    k: Option<Start>,
    marker: Option<(Start, bool)>,
    child: Option<(Pc, u8)>,
    /// The typed versions a restore point holds from the checkout's files.
    kept: BTreeSet<u8>,
    /// The typed versions a restore point holds from commits only the checkout's
    /// HEAD reached.
    kept_commits: BTreeSet<u8>,
    proc: Option<Proc>,
    window: bool,
    wrong_write: bool,
    obl: BTreeSet<u8>,
    next_id: u8,
    edits_left: u8,
    commits_left: u8,
    kills: u8,
}

fn populated(p: usize) -> C {
    content(Commit::O, p)
}

fn proc(s: &mut S) -> &mut Proc {
    s.proc.as_mut().expect("a step runs inside a live call")
}

fn goto(s: &mut S, pc: Pc) {
    proc(s).pc = pc;
}

fn end(s: &mut S) {
    s.proc = None;
}

fn files(s: &S) -> [C; P] {
    s.dir.clone().unwrap_or([C::Abs, C::Abs])
}

fn now(s: &S) -> Start {
    Start {
        files: files(s),
        head: s.head,
    }
}

fn after_files(cfg: &Cfg, i: u8) -> Pc {
    match cfg.op {
        _ if (i as usize) + 1 < P => Pc::Files(i + 1),
        Op::Create if cfg.placement != Placement::Written => Pc::VerifyKeep,
        Op::Create => Pc::Result,
        Op::Remove => Pc::Deregister,
    }
}

/// What the placer puts at path `p`: the record's bytes, or, under
/// `PlacedMismatch`, another version at path 0.
fn placed(cfg: &Cfg, p: usize) -> C {
    match cfg.placement {
        Placement::PlacedMismatch if p == 0 => content(Commit::N, p),
        _ => populated(p),
    }
}

fn marked_start(s: &S) -> Start {
    s.marker
        .as_ref()
        .map(|(st, _)| st.clone())
        .expect("a step after M reads the marker")
}

fn live(verb: Verb) -> bool {
    matches!(verb, Verb::Run | Verb::LeftRunningGit)
}

fn step(s: &mut S, cfg: &Cfg) -> String {
    let op = cfg.op;
    let pr = s.proc.clone().expect("a step runs inside a live call");
    let label = format!("rwv {:?}.{:?}", pr.verb, pr.pc);
    let what: String = match pr.pc {
        Pc::Start => {
            if s.child.is_some() && !cfg.mutants.no_group_rule {
                end(s);
                "busy LeftRunning".into()
            } else {
                match pr.verb {
                    Verb::Run if s.marker.is_some() => {
                        end(s);
                        "refused Interrupted".into()
                    }
                    Verb::Run if now(s) != s.seen => {
                        end(s);
                        "re-read differs from the view: refused Moved".into()
                    }
                    Verb::Run if op == Op::Create && (s.reg || files(s) != [C::Abs, C::Abs]) => {
                        end(s);
                        "the directory is in use: refused".into()
                    }
                    Verb::Run
                        if op == Op::Remove
                            && !cfg.consent
                            && (!s.unreached.is_empty()
                                || (0..P).any(|p| files(s)[p] != populated(p))) =>
                    {
                        end(s);
                        "holds edits or unreached commits, no consent: refused".into()
                    }
                    Verb::Run => {
                        goto(
                            s,
                            match op {
                                Op::Create => Pc::Mark,
                                Op::Remove => Pc::Keep,
                            },
                        );
                        "hold taken; compared".into()
                    }
                    Verb::Recover if s.marker.is_some() => {
                        goto(s, Pc::RecoverMarked);
                        "recover(Resolve)".into()
                    }
                    Verb::Abandon if s.marker.is_some() => {
                        goto(s, Pc::Abandon);
                        "recover(Abandon)".into()
                    }
                    Verb::Recover | Verb::Abandon | Verb::LeftRunningGit => {
                        end(s);
                        "nothing interrupted".into()
                    }
                }
            }
        }
        Pc::Keep => {
            s.k = Some(now(s));
            proc(s).head = s.head;
            if !cfg.mutants.no_keep_first {
                let f = files(s);
                for c in &f {
                    ids(c, &mut s.kept);
                }
                let u = s.unreached.clone();
                s.kept_commits.extend(u);
            }
            goto(s, Pc::Mark);
            "keep-first restore points of edits and unreached commits".into()
        }
        Pc::Mark => {
            let start = s.k.take().unwrap_or_else(|| now(s));
            s.marker = Some((start, false));
            goto(
                s,
                match op {
                    Op::Create => Pc::Register,
                    Op::Remove => Pc::Files(0),
                },
            );
            "marker".into()
        }
        Pc::Register => {
            if files(s) != [C::Abs, C::Abs] {
                if pr.verb == Verb::Run {
                    s.marker = None;
                }
                end(s);
                return format!(
                    "{label}: git refuses a directory that is not empty: {}",
                    if pr.verb == Verb::Run {
                        "nothing written, unmarked, Refused"
                    } else {
                        "nothing written"
                    }
                );
            }
            s.reg = true;
            s.dir = Some([C::Abs, C::Abs]);
            goto(
                s,
                match cfg.placement {
                    Placement::Written => Pc::Files(0),
                    Placement::Placed | Placement::PlacedMismatch => Pc::Place(0),
                },
            );
            "registration and directory, no files".into()
        }
        Pc::Place(i) => {
            let p = i as usize;
            let mut f = files(s);
            let l = if f[p] == C::Abs {
                f[p] = placed(cfg, p);
                format!("path {p} placed from another checkout")
            } else {
                format!("path {p} not empty: left to the fill")
            };
            s.dir = Some(f);
            goto(
                s,
                if p + 1 < P {
                    Pc::Place(i + 1)
                } else {
                    Pc::Files(0)
                },
            );
            l
        }
        Pc::VerifyKeep => {
            let f = files(s);
            let unlike = (0..P).any(|p| f[p] != populated(p));
            let l = if unlike && !cfg.mutants.placed_unverified {
                if !cfg.mutants.verify_unkept {
                    for c in &f {
                        ids(c, &mut s.kept);
                    }
                }
                s.k = Some(now(s));
                "a path unlike the record: the checkout's state kept first"
            } else {
                s.k = Some(now(s));
                "every path holds the record"
            };
            goto(s, Pc::Verify(0));
            l.into()
        }
        Pc::Verify(i) => {
            let p = i as usize;
            let mut f = files(s);
            let seen = s.k.as_ref().map(|k| k.files[p].clone());
            if p + 1 == P {
                s.k = None;
            }
            let l = if f[p] == populated(p) || cfg.mutants.placed_unverified {
                format!("path {p} matches the record")
            } else if Some(&f[p]) == seen.as_ref() {
                f[p] = populated(p);
                format!("path {p} unlike the record, kept: checked out again")
            } else {
                f[p] = populated(p);
                s.window = true;
                format!("path {p} changed since the compare: checked out again (guard window)")
            };
            s.dir = Some(f);
            goto(
                s,
                if p + 1 < P {
                    Pc::Verify(i + 1)
                } else {
                    Pc::Result
                },
            );
            l
        }
        Pc::Files(i) => {
            let p = i as usize;
            let mut f = files(s);
            let (from, to) = match op {
                Op::Create => (C::Abs, populated(p)),
                Op::Remove => (marked_start(s).files[p].clone(), C::Abs),
            };
            if pr.verb == Verb::Recover && op == Op::Create && pr.head != marked_start(s).head {
                s.wrong_write = true;
            }
            let fill_only =
                op == Op::Create && live(pr.verb) && cfg.placement != Placement::Written;
            let l = if f[p] == to {
                format!("path {p} at its end")
            } else if fill_only && f[p] != from {
                format!("path {p} placed: not written")
            } else if f[p] == from {
                f[p] = to;
                format!("path {p} written")
            } else if live(pr.verb) {
                f[p] = to;
                s.window = true;
                format!("path {p} changed since the compare: git writes it (guard window)")
            } else if cfg.mutants.finish_overwrites {
                f[p] = to;
                format!("path {p} changed since the kill: overwritten")
            } else {
                ids(&f[p], &mut s.kept);
                f[p] = to;
                format!(
                    "path {p} unlike the record: kept in the finish's restore point, then written"
                )
            };
            s.dir = Some(f);
            goto(
                s,
                if live(pr.verb) {
                    after_files(cfg, i)
                } else {
                    after_files(
                        &Cfg {
                            placement: Placement::Written,
                            ..*cfg
                        },
                        i,
                    )
                },
            );
            l
        }
        Pc::Deregister => {
            let mut gone = s.unreached.clone();
            for c in &files(s) {
                ids(c, &mut gone);
            }
            let backed_up: BTreeSet<u8> = s.kept.union(&s.kept_commits).copied().collect();
            let window =
                !gone.is_subset(&backed_up) && (files(s) != [C::Abs, C::Abs] || s.head != pr.head);
            s.window |= window;
            s.reg = false;
            s.dir = None;
            s.unreached.clear();
            goto(s, Pc::Result);
            if window {
                "the directory or HEAD changed after this call's compare: removed (guard window)"
                    .into()
            } else {
                "directory and registration removed".into()
            }
        }
        Pc::Result => {
            goto(s, Pc::Unmark);
            "result recorded".into()
        }
        Pc::Unmark => {
            s.marker = None;
            end(s);
            "unmarked".into()
        }
        Pc::RecoverMarked => {
            if let Some((_, r)) = s.marker.as_mut() {
                *r = true;
            }
            goto(s, Pc::Recover);
            "marker records recovering".into()
        }
        Pc::Recover => recover(s, cfg),
        Pc::Abandon => {
            s.marker = None;
            end(s);
            "marker removed; registration and directory as they stand".into()
        }
    };
    format!("{label}: {what}")
}

fn recover(s: &mut S, cfg: &Cfg) -> String {
    let start = marked_start(s);
    match cfg.op {
        Op::Create if !s.reg => {
            goto(s, Pc::Unmark);
            "no registration: nothing written".into()
        }
        Op::Remove if !s.reg => {
            goto(s, Pc::Result);
            "registration gone: removed".into()
        }
        _ if s.head != start.head && !cfg.mutants.recover_ignores_moved => {
            end(s);
            "HEAD moved since the marker: refused Moved".into()
        }
        _ => {
            proc(s).head = s.head;
            goto(s, Pc::Files(0));
            "finish per path".into()
        }
    }
}

fn child_step(s: &mut S, cfg: &Cfg) -> String {
    let (pc, head) = s.child.expect("a running child");
    let mut t = s.clone();
    t.proc = Some(Proc {
        verb: Verb::LeftRunningGit,
        pc,
        head,
    });
    let l = step(&mut t, cfg);
    let next = t.proc.as_ref().map(|p| (p.pc, p.head));
    s.reg = t.reg;
    s.dir = t.dir;
    s.unreached = t.unreached;
    s.kept = t.kept;
    s.kept_commits = t.kept_commits;
    s.window = t.window;
    s.child = next.filter(|(n, _)| git_process(cfg.op, *n));
    format!("git child left running: {l}")
}

fn operator(s: &S, op: Op) -> Vec<(S, String)> {
    let mut out = Vec::new();
    let dir_writable = s.dir.is_some() || op == Op::Create && !s.reg;
    if s.edits_left > 0 && dir_writable {
        for p in 0..P {
            let mut t = s.clone();
            let mut f = files(&t);
            f[p] = C::T(t.next_id, false);
            t.dir = Some(f);
            t.obl.insert(t.next_id);
            t.next_id += 1;
            t.edits_left -= 1;
            out.push((t, format!("operator writes file {p} as T{}", s.next_id)));
        }
    }
    if s.commits_left > 0 && s.reg && s.dir.is_some() {
        let mut t = s.clone();
        for c in &files(s) {
            ids(c, &mut t.unreached);
        }
        t.head += 1;
        t.commits_left -= 1;
        out.push((t, "operator commits on the checkout's detached HEAD".into()));
    }
    out
}

fn present(s: &S) -> BTreeSet<u8> {
    let mut out: BTreeSet<u8> = s.kept.union(&s.kept_commits).copied().collect();
    for c in &files(s) {
        ids(c, &mut out);
    }
    if s.reg {
        out.extend(s.unreached.iter().copied());
    }
    out
}

fn release_own(prev: &S, t: &mut S) {
    let pres = present(t);
    t.obl = t
        .obl
        .iter()
        .copied()
        .filter(|i| pres.contains(i) || !prev.obl.contains(i))
        .collect();
}

/// A version a write in the guard window destroyed: released from what the
/// operator is owed, and counted as the window's.
fn release_window(t: &mut S) {
    if t.window {
        let pres = present(t);
        t.obl.retain(|i| pres.contains(i));
        t.window = false;
    }
}

fn loss(s: &S) -> bool {
    let pres = present(s);
    s.obl.iter().any(|i| !pres.contains(i))
}

fn goal(s: &S) -> bool {
    s.proc.is_none() && s.marker.is_none() && s.child.is_none()
}

pub struct CheckoutsModel {
    cfg: Cfg,
    recovers: std::cell::RefCell<std::collections::HashMap<u64, usize>>,
}

impl CheckoutsModel {
    pub fn new(cfg: Cfg) -> Self {
        Self {
            cfg,
            recovers: Default::default(),
        }
    }

    fn remember(&self, path: &[u64], total: usize) -> usize {
        let mut known = self.recovers.borrow_mut();
        for (i, key) in path.iter().enumerate() {
            known.insert(*key, total - i);
        }
        total
    }

    fn initial_one(
        &self,
        reg: bool,
        dir: Option<[C; P]>,
        unreached: BTreeSet<u8>,
        name: String,
    ) -> (S, String) {
        let mut obl = unreached.clone();
        for c in dir.iter().flatten() {
            ids(c, &mut obl);
        }
        let mut s = S {
            reg,
            dir,
            head: 0,
            unreached,
            seen: Start {
                files: [C::Abs, C::Abs],
                head: 0,
            },
            k: None,
            marker: None,
            child: None,
            kept: BTreeSet::new(),
            kept_commits: BTreeSet::new(),
            proc: Some(Proc {
                verb: Verb::Run,
                pc: Pc::Start,
                head: 0,
            }),
            window: false,
            wrong_write: false,
            obl,
            next_id: 4,
            edits_left: self.cfg.edits,
            commits_left: self.cfg.commits,
            kills: 0,
        };
        s.seen = now(&s);
        (s, name)
    }

    fn drive(&self, start: &S) -> Result<usize, (Vec<String>, String)> {
        let mut s = start.clone();
        let mut trace = Vec::new();
        let mut seen = BTreeSet::new();
        let mut moved = false;
        let mut path = Vec::new();
        for n in 0..100 {
            if goal(&s) {
                return Ok(self.remember(&path, n));
            }
            let key = crate::explore::fingerprint(&(&s, moved));
            let known = self.recovers.borrow().get(&key).copied();
            if let Some(rest) = known {
                return Ok(self.remember(&path, n + rest));
            }
            path.push(key);
            if !seen.insert((s.clone(), moved)) {
                return Err((trace, "cycle: the advised recovery revisits a state".into()));
            }
            let (mut t, l) = if s.proc.is_some() {
                let mut t = s.clone();
                let l = step(&mut t, &self.cfg);
                moved |= l.ends_with("refused Moved");
                (t, l)
            } else if s.child.is_some() {
                let mut t = s.clone();
                let l = child_step(&mut t, &self.cfg);
                (t, l)
            } else {
                let verb = if moved { Verb::Abandon } else { Verb::Recover };
                let mut t = s.clone();
                t.proc = Some(Proc {
                    verb,
                    pc: Pc::Start,
                    head: s.head,
                });
                (t, format!("operator runs the recovering verb ({verb:?})"))
            };
            release_window(&mut t);
            trace.push(l);
            if loss(&t) {
                return Err((trace, "LOSS during recovery".into()));
            }
            s = t;
        }
        Err((trace, "no convergence in 100 steps".into()))
    }
}

impl Model for CheckoutsModel {
    type State = S;

    fn initial(&self) -> Vec<(S, String)> {
        match self.cfg.op {
            Op::Create => vec![
                self.initial_one(false, None, BTreeSet::new(), "directory absent".into()),
                self.initial_one(
                    false,
                    Some([C::Abs, C::Abs]),
                    BTreeSet::new(),
                    "directory empty".into(),
                ),
            ],
            Op::Remove => {
                let mut out = Vec::new();
                for edited in [false, true] {
                    for unreached in [false, true] {
                        let mut f: [C; P] = std::array::from_fn(populated);
                        if edited {
                            f[0] = C::T(0, false);
                        }
                        let u: BTreeSet<u8> = if unreached {
                            [1].into()
                        } else {
                            BTreeSet::new()
                        };
                        out.push(self.initial_one(
                            true,
                            Some(f),
                            u,
                            format!("edited {edited}, unreached commit {unreached}"),
                        ));
                    }
                }
                out
            }
        }
    }

    fn successors(&self, s: &S) -> Vec<(S, String)> {
        let cfg = &self.cfg;
        let mut out = Vec::new();
        match &s.proc {
            Some(pr) => {
                let mut t = s.clone();
                let l = step(&mut t, cfg);
                out.push((t, l));
                let killed_from = out.len();
                let mut k = s.clone();
                k.proc = None;
                out.push((k, "KILL rwv and its git".into()));
                if git_process(cfg.op, pr.pc) && pr.verb == Verb::Run {
                    let mut c = s.clone();
                    c.proc = None;
                    c.child = Some((pr.pc, pr.head));
                    out.push((c, "KILL rwv alone; its git runs on".into()));
                }
                for (t, _) in out.iter_mut().skip(killed_from) {
                    t.kills += 1;
                }
            }
            None => {
                for verb in [Verb::Recover, Verb::Abandon] {
                    if s.marker.is_some() {
                        let mut t = s.clone();
                        t.proc = Some(Proc {
                            verb,
                            pc: Pc::Start,
                            head: s.head,
                        });
                        out.push((t, format!("operator runs recover ({verb:?})")));
                    }
                }
            }
        }
        if s.child.is_some() {
            let mut t = s.clone();
            let l = child_step(&mut t, cfg);
            out.push((t, l));
        }
        if s.proc.is_none() || cfg.concurrent {
            for (mut t, l) in operator(s, cfg.op) {
                release_own(s, &mut t);
                out.push((t, l));
            }
        }
        for (t, _) in out.iter_mut() {
            release_window(t);
        }
        out
    }

    fn check(&self, t: &S, label: &str) -> Vec<Violation> {
        let mut v = Vec::new();
        if loss(t) {
            v.push(Violation {
                kind: "LOSS",
                key: label.split(':').next().unwrap_or(label).into(),
                recovery: None,
            });
        }
        if t.wrong_write {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "recover populated a checkout whose HEAD moved after the kill".into(),
                recovery: None,
            });
        }
        if label.ends_with(": unmarked") && (0..P).any(|p| files(t)[p] == content(Commit::N, p)) {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "a create ended holding a placed file that is not the record's".into(),
                recovery: None,
            });
        }
        if label.contains("(guard window)") {
            v.push(Violation {
                kind: "PARITY-GUARD-WINDOW",
                key: "the call's git wrote over a change made after its compare".into(),
                recovery: None,
            });
        }
        if t.child.is_some() && t.proc.as_ref().is_some_and(|p| p.pc != Pc::Start) {
            v.push(Violation {
                kind: "RACE",
                key: "a call writes beside the git a killed rwv left running".into(),
                recovery: None,
            });
        }
        v
    }

    fn terminal(&self, kind: &str) -> bool {
        kind != "RECOVERY-FAILS" && kind != "PARITY-GUARD-WINDOW"
    }

    fn counts_against(&self, kind: &str) -> bool {
        kind != "PARITY-GUARD-WINDOW"
    }

    fn recovery(&self, t: &S) -> Option<Result<usize, Violation>> {
        if t.proc.is_some() || loss(t) || t.wrong_write {
            return None;
        }
        Some(self.drive(t).map_err(|(tr, why)| Violation {
            kind: "RECOVERY-FAILS",
            key: why,
            recovery: Some(tr),
        }))
    }

    fn pruned(&self, t: &S) -> bool {
        t.kills > self.cfg.kills
    }

    fn show(&self, s: &S) -> String {
        format!(
            "reg {} dir {:?} head {} unreached {:?} marker {:?}{} kept {:?} kept commits {:?} obl {:?}",
            s.reg,
            s.dir,
            s.head,
            s.unreached,
            s.marker.as_ref().map(|(st, r)| (st.head, *r)),
            if s.child.is_some() {
                " git-child-running"
            } else {
                ""
            },
            s.kept,
            s.kept_commits,
            s.obl
        )
    }

    fn canonical(&self, s: &mut S) {
        let mut r = Renaming::default();
        if let Some(dir) = s.dir.as_mut() {
            rename_files(&mut r, dir);
        }
        rename_files(&mut r, &mut s.seen.files);
        if let Some(k) = s.k.as_mut() {
            rename_files(&mut r, &mut k.files);
        }
        if let Some((start, _)) = s.marker.as_mut() {
            rename_files(&mut r, &mut start.files);
        }
        let mut unmet: Vec<((bool, bool, bool, bool), u8)> = s
            .unreached
            .iter()
            .chain(&s.kept)
            .chain(&s.kept_commits)
            .chain(&s.obl)
            .copied()
            .filter(|id| !r.met(*id))
            .collect::<BTreeSet<u8>>()
            .into_iter()
            .map(|id| {
                let held_in = (
                    s.unreached.contains(&id),
                    s.kept.contains(&id),
                    s.kept_commits.contains(&id),
                    s.obl.contains(&id),
                );
                (held_in, id)
            })
            .collect();
        unmet.sort();
        for (_, mut id) in unmet {
            r.name(&mut id);
        }
        r.set(&mut s.unreached);
        r.set(&mut s.kept);
        r.set(&mut s.kept_commits);
        r.set(&mut s.obl);
        s.next_id = r.next();
    }

    fn budget(&self, s: &S) -> Budget {
        [
            self.cfg.kills.saturating_sub(s.kills),
            s.edits_left,
            s.commits_left,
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
        s.commits_left = b[2];
    }
}

/// Renames every typed version in `files`.
fn rename_files(r: &mut Renaming, files: &mut [C; P]) {
    for c in files.iter_mut() {
        rename(r, c);
    }
}

fn rename(r: &mut Renaming, c: &mut C) {
    match c {
        C::T(id, _) => r.name(id),
        C::Merged(x) | C::Markers(x) => rename(r, x),
        _ => {}
    }
}

/// Every step of each table some program counter runs.
pub fn steps_run(op: Op) -> BTreeSet<&'static str> {
    let pcs = [
        Pc::Start,
        Pc::Keep,
        Pc::Mark,
        Pc::Register,
        Pc::Place(0),
        Pc::Files(0),
        Pc::VerifyKeep,
        Pc::Verify(0),
        Pc::Deregister,
        Pc::Result,
        Pc::Unmark,
        Pc::RecoverMarked,
        Pc::Recover,
        Pc::Abandon,
    ];
    let set: BTreeSet<_> = pcs
        .into_iter()
        .filter_map(|pc| table_step(op, pc))
        .collect();
    for name in &set {
        tables::step(op.operation(), name);
    }
    set
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_explored_steps_are_exactly_each_tables_steps() {
        for op in [Op::Create, Op::Remove] {
            let table: BTreeSet<_> = tables::steps(op.operation())
                .iter()
                .map(|s| s.name)
                .collect();
            assert_eq!(steps_run(op), table, "{op:?}");
        }
    }
}
