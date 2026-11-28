//! The non-carry bracketed writes: `BringUp`, `Advance`, `Switch`, `Detach`,
//! `SetAside` and `Commit`, each
//! killed between and inside its steps and finished by `recover(Resolve)`
//! with the per-path finish rule.
//!
//! The checkout moves from S (commit O) to T (commit N) on two paths. The
//! pointer is what the operation moves by compare-and-swap: B's tip for
//! `Advance` and `Commit`, HEAD for `Switch`, the recorded standing for
//! `BringUp` and `SetAside`. A git process the step starts may outlive a
//! kill of rwv alone and finish its own part of the step.

use std::collections::BTreeSet;

use crate::content::{content, ids, ids_of, initial_edits, rename, rename_idx, Commit, Idx, C, P};
use crate::explore::{Budget, Model, Renaming, Violation};
use crate::tables::{self, Operation};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Op {
    BringUp,
    Advance,
    Rewritten,
    Switch,
    Detach,
    SetAside,
    Commit,
}

impl Op {
    pub const ALL: [Op; 7] = [
        Op::BringUp,
        Op::Advance,
        Op::Rewritten,
        Op::Switch,
        Op::Detach,
        Op::SetAside,
        Op::Commit,
    ];

    pub fn parse(s: &str) -> Option<Op> {
        Some(match s {
            "bring-up" => Op::BringUp,
            "advance" => Op::Advance,
            "rewritten" => Op::Rewritten,
            "switch" => Op::Switch,
            "detach" => Op::Detach,
            "set-aside" => Op::SetAside,
            "commit" => Op::Commit,
            _ => return None,
        })
    }

    pub fn operation(self) -> Operation {
        match self {
            Op::BringUp => Operation::BringUp,
            Op::Advance => Operation::Advance,
            Op::Rewritten => Operation::Rewritten,
            Op::Switch => Operation::Switch,
            Op::Detach => Operation::Detach,
            Op::SetAside => Operation::SetAside,
            Op::Commit => Operation::Commit,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    pub finish_overwrites: bool,
    pub no_group_rule: bool,
    pub recover_ignores_moved: bool,
    /// A set-aside's S0 takes a new restore point on every run, even where one it
    /// took before the kill holds the same state.
    pub backup_unkeyed: bool,
    /// An advance under a restore point warrant whose restore point was never kept.
    pub warrant_unkept: bool,
    /// A verb meeting the set-aside's marker whose restore point ref is gone goes
    /// on without re-creating it.
    pub recover_skips_reanchor: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub op: Op,
    pub concurrent: bool,
    pub edits: u8,
    pub moves: u8,
    pub kills: u8,
    /// Reruns of the operation after a kill before its marker.
    pub reruns: u8,
    /// The branch's tip holds a commit only it reaches, so an advance off
    /// it is not a fast-forward and moves under a restore point warrant.
    pub warrant: bool,
    /// How often the operator deletes the restore point ref of the set-aside's
    /// restore point while its marker names it.
    pub unanchors: u8,
    pub mutants: Mutants,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Pc {
    Start,
    SetAsideBackup,
    Mark,
    TakeOut(u8),
    Files(u8),
    Index,
    Pointer,
    CommitMade,
    Result,
    Unmark,
    RecoverMarked,
    Recover,
    Abandon,
}

/// The table step each program counter runs for an operation.
pub fn table_step(op: Op, pc: Pc) -> Option<&'static str> {
    match (op, pc) {
        (Op::SetAside, Pc::SetAsideBackup) => Some("S0"),
        (_, Pc::Mark) => Some("M"),
        (Op::SetAside, Pc::TakeOut(_)) => Some("A1"),
        (Op::BringUp, Pc::Files(_)) => Some("U1"),
        (Op::BringUp, Pc::Index) => Some("U2"),
        (Op::BringUp, Pc::Pointer) => Some("U3"),
        (Op::Advance, Pc::Files(_) | Pc::Index | Pc::Pointer) => Some("A1"),
        (Op::Rewritten | Op::Switch | Op::Detach, Pc::Files(_) | Pc::Index | Pc::Pointer) => {
            Some("W1")
        }
        (Op::SetAside, Pc::Files(_) | Pc::Index) => Some("A2"),
        (Op::SetAside, Pc::Pointer) => Some("A3"),
        (Op::Commit, Pc::CommitMade) => Some("C1"),
        (_, Pc::Result) => Some("R"),
        (_, Pc::Unmark) => Some("U"),
        (
            Op::BringUp
            | Op::Advance
            | Op::Rewritten
            | Op::Switch
            | Op::Detach
            | Op::SetAside
            | Op::Commit,
            Pc::Start
            | Pc::SetAsideBackup
            | Pc::TakeOut(_)
            | Pc::Files(_)
            | Pc::Index
            | Pc::Pointer
            | Pc::CommitMade
            | Pc::RecoverMarked
            | Pc::Recover
            | Pc::Abandon,
        ) => None,
    }
}

/// The steps that one git process performs together, so a kill of rwv
/// alone at one of them leaves that process to finish the rest.
fn same_git_process(op: Op, a: Pc, b: Pc) -> bool {
    let group = |pc: Pc| match (op, pc) {
        (
            Op::Advance | Op::Rewritten | Op::Switch | Op::Detach,
            Pc::Files(_) | Pc::Index | Pc::Pointer,
        ) => 1,
        (Op::SetAside, Pc::Files(_) | Pc::Index) => 2,
        (Op::BringUp, Pc::Files(_)) => 3,
        (Op::Commit, Pc::CommitMade) => 4,
        _ => 0,
    };
    group(a) != 0 && group(a) == group(b)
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
    refused_moved: bool,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    f: [C; P],
    ix: [Idx; P],
    pointer: Commit,
    marker: Option<bool>,
    lock: bool,
    child: Option<Pc>,
    backup: Option<([C; P], [Idx; P])>,
    commit_tree: Option<[Idx; P]>,
    hook_changed_tree: bool,
    kept: BTreeSet<u8>,
    proc: Option<Proc>,
    wrong_write: bool,
    obl: BTreeSet<u8>,
    next_id: u8,
    edits_left: u8,
    moves_left: u8,
    kills: u8,
    /// Every restore point this operation's S0 wrote across its runs, by what it
    /// holds.
    backups_taken: BTreeSet<([C; P], [Idx; P])>,
    /// S0 wrote a restore point of a state one it wrote already holds.
    backup_twice: bool,
    /// The operation ended: unmarked, or its marker abandoned.
    ended: bool,
    reruns_left: u8,
    /// A commit only the branch at S reaches, holding a typed version.
    tip_only: Option<u8>,
    /// The set-aside's restore point ref is gone while its marker names it.
    unanchored: bool,
    unanchors_left: u8,
    verb_since_unanchor: bool,
}

fn start_c(p: usize) -> C {
    content(Commit::O, p)
}

fn target_c(p: usize) -> C {
    content(Commit::N, p)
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

fn keep(s: &mut S, c: &C) {
    ids(c, &mut s.kept);
}

fn keep_idx(s: &mut S, i: &Idx) {
    crate::content::ids_idx(i, &mut s.kept);
}

/// The finish rule: at S write T, at T done, else left and kept in the finish's
/// restore point.
fn finish_file(s: &mut S, p: usize, cfg: &Cfg) -> String {
    if s.f[p] == start_c(p) || cfg.mutants.finish_overwrites && s.f[p] != target_c(p) {
        s.f[p] = target_c(p);
        format!("file {p} := T")
    } else if s.f[p] == target_c(p) {
        format!("file {p} at T")
    } else {
        let c = s.f[p].clone();
        keep(s, &c);
        format!("file {p} changed: left, kept")
    }
}

fn finish_index(s: &mut S, p: usize, cfg: &Cfg) -> String {
    let at_s = s.ix[p] == Idx::Stage0(start_c(p));
    let at_t = s.ix[p] == Idx::Stage0(target_c(p));
    if at_s || cfg.mutants.finish_overwrites && !at_t {
        s.ix[p] = Idx::Stage0(target_c(p));
        format!("entry {p} := T")
    } else if at_t {
        format!("entry {p} at T")
    } else {
        let i = s.ix[p].clone();
        keep_idx(s, &i);
        format!("entry {p} changed: left, kept")
    }
}

/// Whether path `p`'s file and next-commit entry both hold `c`: a path the
/// checking two-way move finds already at the target is nothing to write.
fn holds_both(s: &S, p: usize, c: C) -> bool {
    s.f[p] == c && s.ix[p] == Idx::Stage0(c)
}

fn first_steps(op: Op) -> Pc {
    match op {
        Op::SetAside => Pc::SetAsideBackup,
        Op::BringUp | Op::Advance | Op::Rewritten | Op::Switch | Op::Detach | Op::Commit => {
            Pc::Mark
        }
    }
}

fn after_mark(op: Op) -> Pc {
    match op {
        Op::SetAside => Pc::TakeOut(0),
        Op::Commit => Pc::CommitMade,
        Op::BringUp | Op::Advance | Op::Rewritten | Op::Switch | Op::Detach => Pc::Files(0),
    }
}

fn after_files(i: u8) -> Pc {
    if (i as usize) + 1 < P {
        Pc::Files(i + 1)
    } else {
        Pc::Index
    }
}

/// The pointer's value before and after the operation.
fn pointer_ends(op: Op) -> (Commit, Commit) {
    match op {
        Op::BringUp => (Commit::N, Commit::N),
        Op::Advance | Op::Rewritten | Op::Switch | Op::Detach | Op::SetAside | Op::Commit => {
            (Commit::O, Commit::N)
        }
    }
}

fn step(s: &mut S, cfg: &Cfg) -> String {
    let op = cfg.op;
    let pr = s.proc.clone().expect("a step runs inside a live call");
    let label = format!("rwv {:?}.{:?}", pr.verb, pr.pc);
    let what: String = match pr.pc {
        Pc::Start => {
            s.verb_since_unanchor = true;
            if !cfg.mutants.recover_skips_reanchor {
                s.unanchored = false;
            }
            if s.child.is_some() && !cfg.mutants.no_group_rule {
                end(s);
                "busy LeftRunning".into()
            } else if s.lock {
                end(s);
                "busy VcsMark".into()
            } else {
                match pr.verb {
                    Verb::Run if s.marker.is_some() => {
                        end(s);
                        "refused Interrupted".into()
                    }
                    Verb::Run => {
                        goto(s, first_steps(op));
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
        Pc::SetAsideBackup => {
            let now = (s.f.clone(), s.ix.clone());
            let held = s.backups_taken.contains(&now);
            s.backup = Some(now.clone());
            goto(s, Pc::Mark);
            if held && !cfg.mutants.backup_unkeyed {
                "a restore point of this state from before the kill found: reused".into()
            } else {
                s.backup_twice |= held;
                s.backups_taken.insert(now);
                "SetAside restore point".into()
            }
        }
        Pc::Mark => {
            s.marker = Some(false);
            goto(s, after_mark(op));
            "marker".into()
        }
        Pc::TakeOut(i) => {
            let p = i as usize;
            let (bf, bi) = s.backup.clone().expect("S0 took the restore point");
            let l = if s.f[p] == bf[p] && s.ix[p] == bi[p] {
                s.f[p] = start_c(p);
                s.ix[p] = Idx::Stage0(start_c(p));
                format!("path {p} taken out")
            } else {
                format!("path {p} changed since S0: not taken out")
            };
            goto(
                s,
                if p + 1 < P {
                    Pc::TakeOut(i + 1)
                } else {
                    Pc::Files(0)
                },
            );
            l
        }
        Pc::Files(i) => {
            let p = i as usize;
            let checking_refuses = matches!(
                op,
                Op::Advance | Op::Rewritten | Op::Switch | Op::Detach | Op::SetAside
            ) && i == 0
                && matches!(pr.verb, Verb::Run | Verb::LeftRunningGit)
                && (0..P).any(|q| !holds_both(s, q, start_c(q)) && !holds_both(s, q, target_c(q)));
            if checking_refuses {
                let nothing_written = op != Op::SetAside && pr.verb == Verb::Run;
                if nothing_written {
                    s.marker = None;
                }
                end(s);
                return format!(
                    "{label}: git refuses, writing nothing: {}",
                    if nothing_written {
                        "unmarked, Refused"
                    } else {
                        "StepFailed, interrupted"
                    }
                );
            }
            let l = finish_file(s, p, cfg);
            goto(s, after_files(i));
            l
        }
        Pc::Index => {
            if s.lock {
                end(s);
                return format!("{label}: index.lock exists: StepFailed, interrupted");
            }
            let l: Vec<String> = (0..P).map(|p| finish_index(s, p, cfg)).collect();
            goto(s, Pc::Pointer);
            l.join("; ")
        }
        Pc::Pointer => {
            let (from, to) = pointer_ends(op);
            if s.pointer == from {
                s.pointer = to;
                goto(s, Pc::Result);
                format!("pointer {from:?} -> {to:?} by compare-and-swap")
            } else if s.pointer == to {
                goto(s, Pc::Result);
                "pointer already at T".into()
            } else {
                end(s);
                "compare-and-swap refused: StepFailed, interrupted".into()
            }
        }
        Pc::CommitMade => {
            if s.pointer != Commit::O {
                end(s);
                return format!("{label}: the branch moved: StepFailed, interrupted");
            }
            s.commit_tree = Some(s.ix.clone());
            s.pointer = Commit::N;
            goto(s, Pc::Result);
            "commit made".into()
        }
        Pc::Result => {
            goto(s, Pc::Unmark);
            "result recorded".into()
        }
        Pc::Unmark => {
            s.marker = None;
            s.ended = true;
            end(s);
            "unmarked".into()
        }
        Pc::RecoverMarked => {
            s.marker = Some(true);
            goto(s, Pc::Recover);
            "marker records recovering".into()
        }
        Pc::Recover => recover(s, cfg),
        Pc::Abandon => {
            s.marker = None;
            s.ended = true;
            end(s);
            "marker removed; checkout as it stands".into()
        }
    };
    format!("{label}: {what}")
}

fn recover(s: &mut S, cfg: &Cfg) -> String {
    let op = cfg.op;
    let (from, to) = pointer_ends(op);
    let foreign = s.pointer != from && s.pointer != to;
    if foreign && !cfg.mutants.recover_ignores_moved {
        proc(s).refused_moved = true;
        end(s);
        return "refused Moved".into();
    }
    if foreign {
        s.wrong_write = true;
        s.pointer = from;
    }
    match op {
        Op::Commit => {
            if s.pointer == Commit::O {
                goto(s, Pc::Unmark);
                "nothing committed".into()
            } else if s.hook_changed_tree {
                proc(s).refused_moved = true;
                end(s);
                "a hook changed the tree: refused Moved".into()
            } else {
                goto(s, Pc::Result);
                "the commit the marker names: Finished".into()
            }
        }
        Op::Advance | Op::Rewritten | Op::Switch | Op::Detach if s.pointer == to => {
            goto(s, Pc::Result);
            "pointer at T: Finished".into()
        }
        Op::SetAside => {
            goto(s, Pc::TakeOut(0));
            "finish from the take-out".into()
        }
        Op::BringUp | Op::Advance | Op::Rewritten | Op::Switch | Op::Detach => {
            goto(s, Pc::Files(0));
            "finish per path".into()
        }
    }
}

fn child_step(s: &mut S, cfg: &Cfg) -> String {
    let pc = s.child.expect("a running child");
    let mut t = s.clone();
    t.proc = Some(Proc {
        verb: Verb::LeftRunningGit,
        pc,
        refused_moved: false,
    });
    let l = step(&mut t, cfg);
    let next = t.proc.as_ref().map(|p| p.pc);
    s.f = t.f;
    s.ix = t.ix;
    s.pointer = t.pointer;
    s.kept = t.kept;
    s.commit_tree = t.commit_tree;
    s.child = next.filter(|n| same_git_process(cfg.op, pc, *n));
    format!("git child left running: {l}")
}

fn operator(s: &S, cfg: &Cfg) -> Vec<(S, String)> {
    let mut out = Vec::new();
    if cfg.op == Op::SetAside
        && s.unanchors_left > 0
        && s.proc.is_none()
        && s.marker.is_some()
        && s.backup.is_some()
        && !s.unanchored
    {
        let mut t = s.clone();
        t.unanchored = true;
        t.unanchors_left -= 1;
        t.verb_since_unanchor = false;
        out.push((
            t,
            "operator deletes the set-aside restore point's ref".into(),
        ));
    }
    if s.edits_left > 0 {
        for p in 0..P {
            let mut t = s.clone();
            t.f[p] = C::T(t.next_id, false);
            t.obl.insert(t.next_id);
            t.next_id += 1;
            t.edits_left -= 1;
            out.push((t, format!("operator edits file {p} to T{}", s.next_id)));
            if s.f[p] != target_c(p) {
                let mut t = s.clone();
                t.f[p] = target_c(p);
                t.edits_left -= 1;
                out.push((
                    t,
                    format!("operator writes file {p} as the target holds it"),
                ));
            }
        }
    }
    for p in 0..P {
        if s.ix[p] != Idx::Stage0(s.f[p].clone()) && !s.lock {
            let mut t = s.clone();
            t.ix[p] = Idx::Stage0(t.f[p].clone());
            out.push((t, format!("operator git add {p}")));
        }
    }
    if s.moves_left > 0 && !s.lock && s.pointer != Commit::Other {
        let mut t = s.clone();
        t.pointer = Commit::Other;
        t.moves_left -= 1;
        if let Some(x) = s.tip_only.filter(|_| s.pointer == Commit::O) {
            t.kept.insert(x);
        }
        let mut tree = BTreeSet::new();
        ids_of(&s.f, &s.ix, &mut tree);
        t.kept.extend(tree);
        out.push((t, "operator commits or moves the pointer".into()));
    }
    if s.lock {
        let mut t = s.clone();
        t.lock = false;
        out.push((t, "operator removes index.lock (advised)".into()));
    }
    out
}

fn present(s: &S) -> BTreeSet<u8> {
    let mut out = s.kept.clone();
    if let Some(x) = s.tip_only.filter(|_| s.pointer == Commit::O) {
        out.insert(x);
    }
    ids_of(&s.f, &s.ix, &mut out);
    if let Some((f, i)) = &s.backup {
        ids_of(f, i, &mut out);
    }
    for (f, i) in &s.backups_taken {
        ids_of(f, i, &mut out);
    }
    if let Some(tree) = &s.commit_tree {
        for i in tree {
            crate::content::ids_idx(i, &mut out);
        }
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

fn loss(s: &S) -> bool {
    let pres = present(s);
    s.obl.iter().any(|i| !pres.contains(i))
}

fn goal(s: &S) -> bool {
    s.proc.is_none() && s.marker.is_none() && s.child.is_none() && !s.lock
}

pub struct BracketModel {
    cfg: Cfg,
    recovers: std::cell::RefCell<std::collections::HashMap<u64, usize>>,
}

impl BracketModel {
    pub fn new(cfg: Cfg) -> Self {
        Self {
            cfg,
            recovers: Default::default(),
        }
    }

    /// Records that each state of an advised recovery reaches the goal, and
    /// in how many steps, so a later recovery through it stops there.
    fn remember(&self, path: &[u64], total: usize) -> usize {
        let mut known = self.recovers.borrow_mut();
        for (i, key) in path.iter().enumerate() {
            known.insert(*key, total - i);
        }
        total
    }

    fn initial_one(&self, f: [C; P], ix: [Idx; P], name: String) -> (S, String) {
        let mut obl = BTreeSet::new();
        ids_of(&f, &ix, &mut obl);
        let s = S {
            f,
            ix,
            pointer: pointer_ends(self.cfg.op).0,
            marker: None,
            lock: false,
            child: None,
            backup: None,
            commit_tree: None,
            hook_changed_tree: false,
            kept: BTreeSet::new(),
            proc: Some(Proc {
                verb: Verb::Run,
                pc: Pc::Start,
                refused_moved: false,
            }),
            wrong_write: false,
            obl,
            next_id: 4,
            edits_left: self.cfg.edits,
            moves_left: self.cfg.moves,
            kills: 0,
            backups_taken: BTreeSet::new(),
            backup_twice: false,
            ended: false,
            reruns_left: self.cfg.reruns,
            tip_only: None,
            unanchored: false,
            unanchors_left: self.cfg.unanchors,
            verb_since_unanchor: false,
        };
        let mut s = s;
        if self.cfg.warrant && self.cfg.op == Op::Advance {
            let x = s.next_id;
            s.next_id += 1;
            s.tip_only = Some(x);
            s.obl.insert(x);
            if !self.cfg.mutants.warrant_unkept {
                s.kept.insert(x);
            }
        }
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
            let (t, l) = if s.proc.is_some() {
                let mut t = s.clone();
                let l = step(&mut t, &self.cfg);
                moved |= l.ends_with("refused Moved");
                (t, l)
            } else if s.child.is_some() {
                let mut t = s.clone();
                let l = child_step(&mut t, &self.cfg);
                (t, l)
            } else if s.lock {
                let mut t = s.clone();
                t.lock = false;
                (t, "operator removes index.lock (advised)".into())
            } else {
                let verb = if moved { Verb::Abandon } else { Verb::Recover };
                let mut t = s.clone();
                t.proc = Some(Proc {
                    verb,
                    pc: Pc::Start,
                    refused_moved: false,
                });
                (t, format!("operator runs the recovering verb ({verb:?})"))
            };
            trace.push(l);
            if loss(&t) {
                return Err((trace, "LOSS during recovery".into()));
            }
            s = t;
        }
        Err((trace, "no convergence in 100 steps".into()))
    }
}

impl Model for BracketModel {
    type State = S;

    fn budget(&self, s: &S) -> Budget {
        [
            self.cfg.kills.saturating_sub(s.kills),
            s.edits_left,
            s.moves_left,
            s.reruns_left,
            s.unanchors_left,
            0,
            0,
            0,
        ]
    }

    fn set_budget(&self, s: &mut S, b: Budget) {
        s.kills = self.cfg.kills - b[0];
        s.edits_left = b[1];
        s.moves_left = b[2];
        s.reruns_left = b[3];
        s.unanchors_left = b[4];
    }

    fn canonical(&self, s: &mut S) {
        fn tree(f: &mut [C; P], ix: &mut [Idx; P], r: &mut Renaming) {
            for p in 0..P {
                rename(&mut f[p], r);
                rename_idx(&mut ix[p], r);
            }
        }
        let obl = s.obl.clone();
        s.kept.retain(|t| obl.contains(t));
        let mut r = Renaming::default();
        tree(&mut s.f, &mut s.ix, &mut r);
        if let Some((f, ix)) = s.backup.as_mut() {
            tree(f, ix, &mut r);
        }
        if let Some(ix) = s.commit_tree.as_mut() {
            for i in ix.iter_mut() {
                rename_idx(i, &mut r);
            }
        }
        let mut taken: Vec<_> = std::mem::take(&mut s.backups_taken)
            .into_iter()
            .map(|b| {
                let mut shape = b.clone();
                tree(&mut shape.0, &mut shape.1, &mut Renaming::default());
                (shape, b)
            })
            .collect();
        taken.sort();
        for (_, (mut f, mut ix)) in taken {
            tree(&mut f, &mut ix, &mut r);
            s.backups_taken.insert((f, ix));
        }
        if let Some(x) = s.tip_only.as_mut() {
            r.name(x);
        }
        let mut both: BTreeSet<u8> = s.obl.intersection(&s.kept).copied().collect();
        r.set(&mut both);
        r.set(&mut s.obl);
        r.set(&mut s.kept);
        s.next_id = r.next();
    }

    fn initial(&self) -> Vec<(S, String)> {
        let clean_f: [C; P] = std::array::from_fn(start_c);
        let clean_i: [Idx; P] = std::array::from_fn(|p| Idx::Stage0(start_c(p)));
        match self.cfg.op {
            Op::BringUp | Op::Advance | Op::Rewritten | Op::Switch | Op::Detach => {
                vec![self.initial_one(clean_f, clean_i, "clean at S".into())]
            }
            Op::Commit => {
                let mut f = clean_f;
                let mut ix = clean_i;
                f[0] = C::T(0, false);
                ix[0] = Idx::Stage0(C::T(0, false));
                vec![self.initial_one(f, ix, "T0 staged".into())]
            }
            Op::SetAside => {
                let mut out = Vec::new();
                let edits = initial_edits();
                for (n0, c0) in &edits {
                    for (n1, c1) in &edits {
                        let mut f = clean_f.clone();
                        let mut ix = clean_i.clone();
                        for (p, c) in [(0usize, c0), (1usize, c1)] {
                            let (w, i) = c((p * 2) as u8);
                            if w != C::Abs {
                                f[p] = w;
                            }
                            if i != C::Abs {
                                ix[p] = Idx::Stage0(i);
                            }
                        }
                        out.push(self.initial_one(f, ix, format!("{n0} / {n1}")));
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
                if cfg.op == Op::Commit && pr.pc == Pc::CommitMade && t.commit_tree.is_some() {
                    let mut h = t.clone();
                    h.hook_changed_tree = true;
                    out.push((h, format!("{l} (a hook changed the tree)")));
                }
                out.push((t, l));
                let killed_from = out.len();
                let mut k = s.clone();
                k.proc = None;
                out.push((k, "KILL rwv and its git".into()));
                if same_git_process(cfg.op, pr.pc, pr.pc) {
                    let mut c = s.clone();
                    c.proc = None;
                    c.child = Some(pr.pc);
                    out.push((c, "KILL rwv alone; its git runs on".into()));
                }
                if let Pc::Files(i) = pr.pc {
                    let p = i as usize;
                    if s.f[p] == start_c(p) {
                        let mut d = s.clone();
                        d.f[p] = C::Debris;
                        d.proc = None;
                        out.push((d, format!("KILL inside file {p}'s write (debris)")));
                    }
                }
                if pr.pc == Pc::Index && !s.lock {
                    let mut d = s.clone();
                    d.lock = true;
                    d.proc = None;
                    out.push((d, "KILL inside the index write (index.lock left)".into()));
                }
                for (t, _) in out.iter_mut().skip(killed_from) {
                    t.kills += 1;
                }
            }
            None => {
                if s.marker.is_none() && s.backup.is_some() && !s.ended && s.reruns_left > 0 {
                    let mut t = s.clone();
                    t.reruns_left -= 1;
                    t.proc = Some(Proc {
                        verb: Verb::Run,
                        pc: Pc::Start,
                        refused_moved: false,
                    });
                    out.push((t, "operator runs the operation again".into()));
                }
                for verb in [Verb::Recover, Verb::Abandon] {
                    if s.marker.is_some() {
                        let mut t = s.clone();
                        t.proc = Some(Proc {
                            verb,
                            pc: Pc::Start,
                            refused_moved: false,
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
            for (mut t, l) in operator(s, &self.cfg) {
                release_own(s, &mut t);
                out.push((t, l));
            }
        }
        out
    }

    fn check(&self, t: &S, label: &str) -> Vec<Violation> {
        let mut v = Vec::new();
        if t.proc.is_none() && t.verb_since_unanchor && t.unanchored {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "a verb met the set-aside's restore point with its ref gone and left it unanchored"
                    .into(),
                recovery: None,
            });
        }
        if t.backup_twice {
            v.push(Violation {
                kind: "DUPLICATE-BACKUP",
                key: "a rerun took a second restore point of a state one restore point of the operation holds"
                    .into(),
                recovery: None,
            });
        }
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
                key: "recover moved a pointer it did not move".into(),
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
        kind != "RECOVERY-FAILS"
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
            "files {:?} index {:?} pointer {:?} marker {:?}{}{} kept {:?} obl {:?}",
            s.f,
            s.ix,
            s.pointer,
            s.marker,
            if s.lock { " index.lock" } else { "" },
            if s.child.is_some() {
                " git-child-running"
            } else {
                ""
            },
            s.kept,
            s.obl
        )
    }
}

/// Every step of each explored table some program counter runs.
pub fn steps_run(op: Op) -> BTreeSet<&'static str> {
    let pcs = [
        Pc::Start,
        Pc::SetAsideBackup,
        Pc::Mark,
        Pc::TakeOut(0),
        Pc::Files(0),
        Pc::Index,
        Pc::Pointer,
        Pc::CommitMade,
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
        for op in Op::ALL {
            let table: BTreeSet<_> = tables::steps(op.operation())
                .iter()
                .map(|s| s.name)
                .collect();
            assert_eq!(steps_run(op), table, "{op:?}");
        }
    }
}
