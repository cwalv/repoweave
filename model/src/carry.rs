//! The carry (`bring(BranchTip { Carry })`) as an instance of the kill
//! bracket: its steps C0 to C10, `recover(Resolve)` by marker phase, the
//! walk-away `restore_backup(Whole)` under one marker, the hold, and the VCS
//! child a killed rwv leaves running.
//!
//! Two planned paths; contents are symbolic; each rwv step is one atomic
//! persistent write; a kill may fall between any two steps, inside a file
//! write (debris), inside the locked index write (`index.lock` left), inside
//! a write of HEAD (`HEAD.lock` left), or take rwv alone while the git
//! writing the files runs on. The file writes are one `read-tree -m -u`,
//! which compares every file it will write before it writes the first: a
//! first run refuses when any of them changed since the snapshot, and an
//! edit landing between that compare and the write of its file is
//! overwritten, as by any git checkout (`PARITY-WRITE-WINDOW`).

use std::collections::BTreeSet;

use crate::content::{
    content, ids, ids_idx, ids_of, initial_edits, merge, unmerged, Commit, Idx, C, P,
};
use crate::explore::{Model, Renaming, Violation};
use crate::tables::{self, Operation};

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    pub k2_before_c6: bool,
    pub no_group_rule: bool,
    pub walkaway_marks_planned: bool,
    pub finish_overwrites: bool,
    pub restore_index_unchecked: bool,
    pub c5_unchecked: bool,
    pub head_lock_unadvised: bool,
    /// C1 writes a new K even where the state it keeps matches a K a
    /// killed run of the carry wrote.
    pub k_always_new: bool,
    /// A verb meeting a marker or record whose K's restore point ref is gone goes
    /// on without re-creating it.
    pub recover_skips_reanchor: bool,
    /// An interrupted restore's marker names its restore points by name only, so
    /// its rerun cannot re-create a restore point ref that is gone.
    pub restore_names_k_only: bool,
    /// `rwv doctor --fix` leaves the record of a stop the checkout no longer
    /// stands at.
    pub fix_leaves_ended_outside: bool,
    /// `rwv doctor --fix` run in another workspace releases the record of a
    /// stop the checkout no longer stands at, at any time, a verb running in
    /// the checkout's own workspace or not. The code releases it only from
    /// the checkout's own workspace; this run shows the place is not what
    /// keeps the release safe.
    pub fix_from_elsewhere_releases: bool,
    /// The carry's verb refuses a stop held on the branch (moved again
    /// with conflicts standing, gone, or checked out elsewhere) instead of
    /// resuming it.
    pub held_stop_refused: bool,
}

/// What the branch's move does to path 1: path 0 is always edited by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Edits,
    /// Path 1 is absent at O and added by N: a file the carry creates.
    Creates,
    /// Path 1 is deleted by N: a file the carry removes.
    Deletes,
}

impl Shape {
    pub fn parse(s: &str) -> Option<Shape> {
        match s {
            "edits" => Some(Shape::Edits),
            "creates" => Some(Shape::Creates),
            "deletes" => Some(Shape::Deletes),
            _ => None,
        }
    }

    fn content(self, c: Commit, p: usize) -> C {
        match (self, c, p) {
            (Shape::Creates, Commit::O, 1) | (Shape::Deletes, Commit::N | Commit::N2, 1) => C::Abs,
            _ => content(c, p),
        }
    }
}

/// The three-way merge, where a side that is absent conflicts with any
/// change on the other (add/add, modify/delete), as `merge-tree` reports.
fn merge3(base: &C, ours: &C, theirs: &C) -> (C, bool) {
    if theirs == base || theirs == ours || ours == base {
        return merge(base, ours, theirs);
    }
    match (base, ours, theirs) {
        (_, _, C::Abs) => (ours.clone(), true),
        (C::Abs, _, _) | (_, C::Abs, _) => (C::Markers(Box::new(theirs.clone())), true),
        _ => merge(base, ours, theirs),
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub concurrent: bool,
    pub edits: u8,
    pub seat: u8,
    pub resets: u8,
    pub carries: u8,
    pub walkaways: u8,
    pub kills: u8,
    /// How often the operator deletes the restore point ref of the K a carry's
    /// marker or record names.
    pub unanchors: u8,
    pub shape: Shape,
    pub deletes: bool,
    pub init: (Option<usize>, Option<usize>),
    pub mutants: Mutants,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct Plan {
    pub o: Commit,
    pub n: Commit,
    tw: [C; P],
    ti: [C; P],
    planned: [bool; P],
    ft: [C; P],
    it: [Idx; P],
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Backup {
    f: [C; P],
    ix: [Idx; P],
    plan: Option<Box<Plan>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Head {
    Attached,
    Detached(Commit),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Phase {
    Planned,
    Writing,
    Written,
    Attaching,
    MovingOn,
    PuttingBack,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Marker {
    op: Operation,
    phase: Phase,
    k: u8,
    keep_first: Option<u8>,
    recovering: bool,
    failed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Stop {
    Done,
    ConflictsBeforeMovingOn,
    BranchGone,
    BranchElsewhere,
    SetBack,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Record {
    stop: Stop,
    k: u8,
    at: Commit,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Verb {
    MergeEditedDrift,
    WalkAway,
    AbandonInterrupted,
    DoctorFix,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Pc {
    Start,
    C0,
    NothingToCarry,
    C1,
    C2,
    C3,
    C4,
    C5(u8),
    C6,
    C7,
    C8a,
    C8b,
    C8bVerify,
    C9,
    C10,
    Print,
    RecoverMarked,
    Recover,
    WalkKeep,
    WalkMark,
    WalkFiles(u8),
    WalkIndex,
    WalkHead,
    WalkRecord,
    WalkUnmark,
    Abandon,
    DoctorFix,
}

/// The step table and step each program counter runs, so every transition
/// label and every kill point is one of the tables' names.
pub fn table_step(pc: Pc) -> Option<(Operation, &'static str)> {
    let carry = |n| Some((Operation::Carry, n));
    let walk = |n| Some((Operation::RestoreBackup, n));
    match pc {
        Pc::C0 => carry("C0"),
        Pc::C1 => carry("C1"),
        Pc::C2 => carry("C2"),
        Pc::C3 => carry("C3"),
        Pc::C4 => carry("C4"),
        Pc::C5(_) => carry("C5"),
        Pc::C6 => carry("C6"),
        Pc::C7 => carry("C7"),
        Pc::C8a => carry("C8a"),
        Pc::C8b | Pc::C8bVerify => carry("C8b"),
        Pc::C9 => carry("C9"),
        Pc::C10 => carry("C10"),
        Pc::WalkKeep => walk("K"),
        Pc::WalkMark => walk("M"),
        Pc::WalkFiles(_) => walk("W1"),
        Pc::WalkIndex => walk("W2"),
        Pc::WalkHead => walk("W3"),
        Pc::WalkRecord => walk("R"),
        Pc::WalkUnmark => walk("U"),
        Pc::Start
        | Pc::NothingToCarry
        | Pc::Print
        | Pc::RecoverMarked
        | Pc::Recover
        | Pc::Abandon
        | Pc::DoctorFix => None,
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Proc {
    verb: Verb,
    pc: Pc,
    o: Commit,
    plan: Option<Box<Plan>>,
    k: Option<u8>,
    keep_first: Option<u8>,
    stop: Option<Stop>,
    refused_moved: bool,
    /// Once `read-tree` has compared: the files it will write, and those of
    /// them it found at their input.
    c5_due: Option<(u8, u8)>,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Child {
    plan: Box<Plan>,
    next: u8,
    due: (u8, u8),
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    f: [C; P],
    ix: [Idx; P],
    head: Head,
    files_at: Commit,
    b: Option<Commit>,
    elsewhere: bool,
    attach_entry: Option<Commit>,
    marker: Option<Marker>,
    record: Option<Record>,
    lock: bool,
    head_lock: bool,
    /// Set on the state a git write reached by overwriting a file changed
    /// after the write compared it.
    overwrote_in_window: bool,
    backups: Vec<Backup>,
    kept: BTreeSet<u8>,
    carries: u8,
    walkaways: u8,
    kills: u8,
    rwv_wrote: u8,
    proc: Option<Proc>,
    child: Option<Child>,
    obl: BTreeSet<u8>,
    next_id: u8,
    edits_left: u8,
    seat_left: u8,
    resets_left: u8,
    /// Each K the store holds, by what it keeps: its
    /// commits are dated by the tip, so the same state makes the same K.
    k_written: BTreeSet<Backup>,
    /// C1 wrote a K the store already held.
    k_twice: bool,
    /// The K whose restore point ref the operator deleted while a marker or record
    /// named it: still readable, and kept from a gc by nothing.
    unanchored: BTreeSet<u8>,
    unanchors_left: u8,
    /// A verb has run since the last delete.
    verb_since_unanchor: bool,
}

/// A file standing where the index has no entry: untracked, so not in
/// `T_W`, which `add -u` builds from the index's paths.
fn untracked(s: &S, p: usize) -> bool {
    s.ix[p] == Idx::Stage0(C::Abs) && s.f[p] != C::Abs
}

fn make_plan(s: &S, shape: Shape, o: Commit, n: Commit) -> Plan {
    let tw: [C; P] = std::array::from_fn(|p| {
        if untracked(s, p) {
            C::Abs
        } else {
            s.f[p].clone()
        }
    });
    let ti: [C; P] = std::array::from_fn(|p| match &s.ix[p] {
        Idx::Stage0(c) => c.clone(),
        Idx::Unmerged(..) => unreachable!("a carry refuses unmerged entries before it plans"),
    });
    let mut planned = [false; P];
    let mut ft: [C; P] = std::array::from_fn(|_| C::Abs);
    let mut it: [Idx; P] = std::array::from_fn(|_| Idx::Stage0(C::Abs));
    for p in 0..P {
        let base = shape.content(o, p);
        let ours = shape.content(n, p);
        let (rw, cw) = merge3(&base, &ours, &tw[p]);
        let (ri, ci) = merge3(&base, &ours, &ti[p]);
        planned[p] = rw != tw[p] || ri != ti[p] || cw || ci;
        it[p] = if cw {
            Idx::Unmerged(base.clone(), ours.clone(), tw[p].clone())
        } else if ci {
            Idx::Unmerged(base.clone(), ours.clone(), ti[p].clone())
        } else {
            Idx::Stage0(ri)
        };
        ft[p] = rw;
    }
    Plan {
        o,
        n,
        tw,
        ti,
        planned,
        ft,
        it,
    }
}

#[derive(PartialEq, Clone, Copy, Debug)]
pub enum Standing {
    Input,
    Target,
    Changed,
}

fn file_class(pl: &Plan, p: usize, f: &C) -> Standing {
    if *f == pl.tw[p] {
        Standing::Input
    } else if *f == pl.ft[p] {
        Standing::Target
    } else {
        Standing::Changed
    }
}

fn index_class(pl: &Plan, p: usize, ix: &Idx) -> Standing {
    if *ix == Idx::Stage0(pl.ti[p].clone()) {
        Standing::Input
    } else if *ix == pl.it[p] {
        Standing::Target
    } else if matches!(pl.ft[p], C::Markers(_)) && *ix == Idx::Stage0(pl.ft[p].clone()) {
        Standing::Input
    } else {
        Standing::Changed
    }
}

#[derive(PartialEq, Clone, Copy, Debug)]
pub enum Rule {
    Unplanned,
    WriteAtInput,
    Resolved,
    StoppedCarryConflict,
}

fn rule(pl: &Plan, s: &S, p: usize) -> Rule {
    if !pl.planned[p] {
        return Rule::Unplanned;
    }
    let fc = file_class(pl, p, &s.f[p]);
    let ic = index_class(pl, p, &s.ix[p]);
    if fc != Standing::Changed && ic != Standing::Changed {
        return Rule::WriteAtInput;
    }
    if matches!(pl.it[p], Idx::Unmerged(..))
        && fc != Standing::Input
        && s.ix[p] == Idx::Stage0(s.f[p].clone())
        && s.f[p] != pl.ft[p]
    {
        return Rule::Resolved;
    }
    Rule::StoppedCarryConflict
}

fn stopped_carry_stages(pl: &Plan, s: &S, p: usize) -> Idx {
    let only_index = file_class(pl, p, &s.f[p]) != Standing::Changed;
    let stage1 = if only_index {
        pl.ti[p].clone()
    } else {
        pl.tw[p].clone()
    };
    let stage3 = if only_index {
        match &s.ix[p] {
            Idx::Stage0(e) | Idx::Unmerged(_, _, e) => e.clone(),
        }
    } else {
        s.f[p].clone()
    };
    Idx::Unmerged(stage1, pl.ft[p].clone(), stage3)
}

fn file_write_due(pl: &Plan, s: &S, p: usize) -> bool {
    rule(pl, s, p) == Rule::WriteAtInput
        && file_class(pl, p, &s.f[p]) == Standing::Input
        && pl.ft[p] != s.f[p]
}

fn all_at_target(pl: &Plan, s: &S) -> bool {
    (0..P).all(|p| match rule(pl, s, p) {
        Rule::Unplanned | Rule::Resolved => true,
        Rule::WriteAtInput => {
            (file_class(pl, p, &s.f[p]) != Standing::Input || pl.ft[p] == pl.tw[p])
                && (index_class(pl, p, &s.ix[p]) != Standing::Input
                    || Idx::Stage0(pl.ti[p].clone()) == pl.it[p])
        }
        Rule::StoppedCarryConflict => s.ix[p] == stopped_carry_stages(pl, s, p),
    })
}

fn file_bit(p: usize) -> u8 {
    1 << p
}

fn index_bit(p: usize) -> u8 {
    1 << (P + p)
}

fn keep_snapshot(s: &mut S) {
    let mut o = BTreeSet::new();
    ids_of(&s.f, &s.ix, &mut o);
    s.kept.extend(o);
}

/// The versions a K holds. One holding a version nothing else holds, not
/// even an obligation, can never match a later C1's K, whose versions all
/// stand somewhere.
fn backup_ids(b: &Backup) -> BTreeSet<u8> {
    let mut out = BTreeSet::new();
    ids_of(&b.f, &b.ix, &mut out);
    if let Some(pl) = &b.plan {
        for p in 0..P {
            ids(&pl.tw[p], &mut out);
            ids(&pl.ti[p], &mut out);
            ids(&pl.ft[p], &mut out);
            ids_idx(&pl.it[p], &mut out);
        }
    }
    out
}

fn present(s: &S) -> BTreeSet<u8> {
    let mut out = BTreeSet::new();
    ids_of(&s.f, &s.ix, &mut out);
    out.extend(s.kept.iter().copied());
    for b in &s.backups {
        ids_of(&b.f, &b.ix, &mut out);
        if let Some(pl) = &b.plan {
            for p in 0..P {
                ids(&pl.tw[p], &mut out);
                ids(&pl.ti[p], &mut out);
                ids(&pl.ft[p], &mut out);
                ids_idx(&pl.it[p], &mut out);
            }
        }
    }
    out
}

fn ended_outside(s: &S) -> bool {
    match s.record {
        Some(r) if r.stop != Stop::Done => s.head != Head::Detached(r.at),
        _ => false,
    }
}

fn plan_of(s: &S, k: u8) -> Plan {
    *s.backups[k as usize]
        .plan
        .clone()
        .expect("a carry's restore point K holds its plan J")
}

fn new_proc(verb: Verb, pc: Pc, o: Commit) -> Proc {
    Proc {
        verb,
        pc,
        o,
        plan: None,
        k: None,
        keep_first: None,
        stop: None,
        refused_moved: false,
        c5_due: None,
    }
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

fn first_planned(pl: &Plan) -> Pc {
    (0..P)
        .find(|p| pl.planned[*p])
        .map_or(Pc::C6, |p| Pc::C5(p as u8))
}

fn next_planned(pl: &Plan, i: u8) -> Pc {
    ((i as usize + 1)..P)
        .find(|p| pl.planned[*p])
        .map_or(Pc::C6, |p| Pc::C5(p as u8))
}

/// From HEAD detached at N: the stop the branch calls for, or moving on to
/// its new tip.
fn decide_detached(s: &mut S, pl: &Plan) -> String {
    s.head = Head::Detached(pl.n);
    s.files_at = pl.n;
    match s.b {
        None => {
            proc(s).stop = Some(Stop::BranchGone);
            goto(s, Pc::C9);
            "hold BranchGone".into()
        }
        Some(_) if s.elsewhere => {
            proc(s).stop = Some(Stop::BranchElsewhere);
            goto(s, Pc::C9);
            "hold BranchElsewhere".into()
        }
        Some(_) if unmerged(&s.ix) => {
            proc(s).stop = Some(Stop::ConflictsBeforeMovingOn);
            goto(s, Pc::C9);
            "hold ConflictsBeforeMovingOn".into()
        }
        Some(to) => {
            if let Some(m) = s.marker.as_mut() {
                m.phase = Phase::MovingOn;
            }
            let verb = proc(s).verb;
            *proc(s) = new_proc(verb, Pc::C0, pl.n);
            format!("marker MovingOn; carrying on from {:?} to {to:?}", pl.n)
        }
    }
}

fn start(s: &mut S, cfg: &Cfg) -> String {
    let verb = proc(s).verb;
    s.verb_since_unanchor = true;
    if !cfg.mutants.recover_skips_reanchor {
        let by_name = match s.marker {
            Some(m) if cfg.mutants.restore_names_k_only && m.op == Operation::RestoreBackup => {
                m.keep_first.into_iter().chain([m.k]).collect()
            }
            _ => BTreeSet::new(),
        };
        s.unanchored.retain(|k| by_name.contains(k));
    }
    if s.child.is_some() && !cfg.mutants.no_group_rule {
        end(s);
        return "busy LeftRunning (the git a killed rwv started still runs)".into();
    }
    if s.lock && verb != Verb::DoctorFix {
        end(s);
        return "busy VcsMark".into();
    }
    match verb {
        Verb::MergeEditedDrift => match (s.marker, s.record) {
            (Some(m), _) if m.op == Operation::Carry => {
                goto(s, Pc::RecoverMarked);
                "interrupted carry: recover(Resolve)".into()
            }
            (Some(_), _) => {
                end(s);
                "refused Interrupted { RestoreBackup }: names rwv restore-point restore".into()
            }
            (None, Some(_)) if ended_outside(s) => {
                s.record = None;
                end(s);
                "stop ended outside: released".into()
            }
            (None, Some(r)) => match r.stop {
                Stop::Done => {
                    goto(s, Pc::Print);
                    "done record: print".into()
                }
                Stop::SetBack => {
                    proc(s).o = r.at;
                    goto(s, Pc::C0);
                    "set back: bring(BranchTip { Carry })".into()
                }
                Stop::ConflictsBeforeMovingOn | Stop::BranchGone | Stop::BranchElsewhere
                    if cfg.mutants.held_stop_refused =>
                {
                    end(s);
                    "held stop: refused Unsupported".into()
                }
                Stop::ConflictsBeforeMovingOn | Stop::BranchGone | Stop::BranchElsewhere => {
                    if unmerged(&s.ix) {
                        end(s);
                        return "resume refused Unresolved".into();
                    }
                    let pl = plan_of(s, r.k);
                    let p = proc(s);
                    p.plan = Some(Box::new(pl));
                    p.k = Some(r.k);
                    p.pc = Pc::C8a;
                    "held stop: resume(Continue)".into()
                }
            },
            (None, None) => {
                if s.head == Head::Attached && s.b.is_some_and(|b| b != s.files_at) {
                    proc(s).o = s.files_at;
                    goto(s, Pc::C0);
                    "behind: bring(BranchTip { Carry })".into()
                } else {
                    end(s);
                    "nothing to carry".into()
                }
            }
        },
        Verb::WalkAway => match s.marker {
            Some(m) if m.op == Operation::RestoreBackup => {
                let p = proc(s);
                p.k = Some(m.k);
                p.keep_first = m.keep_first;
                p.pc = Pc::RecoverMarked;
                "interrupted RestoreBackup: the same restore again".into()
            }
            Some(m) => {
                proc(s).k = Some(m.k);
                goto(s, Pc::WalkKeep);
                "walk away from an interrupted carry".into()
            }
            None => match s.record {
                Some(r) => {
                    proc(s).k = Some(r.k);
                    goto(s, Pc::WalkKeep);
                    "walk away from a stopped carry".into()
                }
                None => {
                    end(s);
                    "no restore point named".into()
                }
            },
        },
        Verb::AbandonInterrupted => {
            goto(s, Pc::Abandon);
            String::new()
        }
        Verb::DoctorFix => {
            goto(s, Pc::DoctorFix);
            String::new()
        }
    }
}

fn recover(s: &mut S) -> String {
    let m = s
        .marker
        .expect("recover runs under the marker it took over");
    if m.op == Operation::RestoreBackup {
        goto(s, Pc::WalkFiles(0));
        return "finish the restore: per path, at keep-first -> K's, at K's -> done, else left"
            .into();
    }
    let pl = plan_of(s, m.k);
    {
        let p = proc(s);
        p.plan = Some(Box::new(pl.clone()));
        p.k = Some(m.k);
        p.o = pl.o;
    }
    let at_o = s.head == Head::Detached(pl.o);
    let at_n = s.head == Head::Detached(pl.n);
    match m.phase {
        Phase::Planned if s.head == Head::Attached => {
            s.marker = None;
            proc(s).o = s.files_at;
            goto(s, Pc::Start);
            "NothingWritten: unmarked; the verb plans again".into()
        }
        Phase::Planned if at_o => set_back(s, pl.o, m.k),
        Phase::MovingOn if at_n => set_back(s, pl.n, m.k),
        Phase::Writing if at_o => {
            goto(s, first_planned(&pl));
            "finish from Writing".into()
        }
        Phase::Written if at_o => {
            if all_at_target(&pl, s) {
                goto(s, Pc::C8a);
                "Written, every component at target".into()
            } else {
                if let Some(mk) = s.marker.as_mut() {
                    mk.phase = Phase::Writing;
                }
                goto(s, first_planned(&pl));
                "changed since the writes: phase back to Writing".into()
            }
        }
        Phase::Written if s.head == Head::Attached && s.b == Some(pl.n) => {
            if all_at_target(&pl, s) {
                proc(s).stop = Some(Stop::Done);
                goto(s, Pc::C9);
                "attached by the operator after the writes: done".into()
            } else {
                refuse_moved(s)
            }
        }
        Phase::Attaching if at_o || at_n => {
            goto(s, Pc::C8b);
            "Attaching, before the attach: attach from where HEAD stands".into()
        }
        Phase::Attaching if s.head == Head::Attached => {
            if s.attach_entry == Some(pl.n) {
                proc(s).stop = Some(Stop::Done);
                goto(s, Pc::C9);
                "own attach entry at N: done".into()
            } else {
                if head_locked(s) {
                    return HEAD_LOCKED.into();
                }
                let l = decide_detached(s, &pl);
                format!("own attach entry elsewhere: detached at N; {l}")
            }
        }
        Phase::Written | Phase::Attaching | Phase::Writing if at_n && pl.o != pl.n => {
            let l = decide_detached(s, &pl);
            format!("stop decided, not recorded: {l}")
        }
        Phase::Planned
        | Phase::Writing
        | Phase::Written
        | Phase::Attaching
        | Phase::MovingOn
        | Phase::PuttingBack => refuse_moved(s),
    }
}

fn set_back(s: &mut S, at: Commit, k: u8) -> String {
    s.record = Some(Record {
        stop: Stop::SetBack,
        k,
        at,
    });
    s.marker = None;
    goto(s, Pc::Start);
    format!("nothing of this carry written: set-back record at {at:?}; LeftStopped")
}

fn refuse_moved(s: &mut S) -> String {
    proc(s).refused_moved = true;
    end(s);
    "refused Moved".into()
}

/// `read-tree -m -u`'s compare before its first write: the files it will
/// write and those found at their input, or `None` where a first run's
/// compare finds a file it would write changed since the snapshot and
/// refuses the whole write. A finish's private index is built from what
/// stands, so it writes exactly the files still at their input.
fn c5_compare(pl: &Plan, s: &S, cfg: &Cfg) -> Option<(u8, u8)> {
    let finishing = s.marker.is_some_and(|m| m.recovering);
    let mut due = 0;
    let mut at_input = 0;
    for p in 0..P {
        if !pl.planned[p] {
            continue;
        }
        let input = file_class(pl, p, &s.f[p]) == Standing::Input;
        if input {
            at_input |= file_bit(p);
        }
        let write = if finishing {
            file_write_due(pl, s, p) || cfg.mutants.finish_overwrites && s.f[p] != pl.ft[p]
        } else if pl.ft[p] == pl.tw[p] {
            false
        } else if input || cfg.mutants.c5_unchecked {
            true
        } else {
            return None;
        };
        if write {
            due |= file_bit(p);
        }
    }
    Some((due, at_input))
}

/// Writes file `p` as `read-tree` does once it has compared: without
/// looking again. An operator's version that landed after the compare is
/// overwritten, as by any git checkout.
fn c5_write(s: &mut S, pl: &Plan, p: usize, due: (u8, u8)) -> bool {
    if due.0 & file_bit(p) == 0 {
        return false;
    }
    if due.1 & file_bit(p) != 0 && s.f[p] != pl.tw[p] && s.f[p] != pl.ft[p] {
        s.overwrote_in_window = true;
    }
    s.f[p] = pl.ft[p].clone();
    s.rwv_wrote |= file_bit(p);
    true
}

/// A write of HEAD meets `HEAD.lock` a kill inside an earlier one left: the
/// step fails and the call ends, the marker recording the failure.
fn head_locked(s: &mut S) -> bool {
    if !s.head_lock {
        return false;
    }
    if let Some(m) = s.marker.as_mut() {
        m.failed = true;
    }
    end(s);
    true
}

const HEAD_LOCKED: &str = "HEAD.lock exists: StepFailed";

fn step(s: &mut S, cfg: &Cfg) -> String {
    let pr = s.proc.clone().expect("a step runs inside a live call");
    let label = format!("rwv {:?}.{:?}", pr.verb, pr.pc);
    let what = match pr.pc {
        Pc::Start => start(s, cfg),
        Pc::C0 => {
            if unmerged(&s.ix) {
                end(s);
                return format!("{label}: refused Unresolved");
            }
            let Some(n) = s.b else {
                end(s);
                return format!("{label}: refused Moved (branch gone)");
            };
            if s.elsewhere {
                end(s);
                return format!("{label}: refused HeldBy");
            }
            let pl = make_plan(s, cfg.shape, pr.o, n);
            if (0..P).any(|p| pl.planned[p] && pl.ft[p] != C::Abs && untracked(s, p)) {
                end(s);
                return format!("{label}: held InTheWay");
            }
            let nothing = !pl.planned.iter().any(|x| *x);
            proc(s).plan = Some(Box::new(pl));
            if nothing {
                goto(s, Pc::NothingToCarry);
                "nothing planned".into()
            } else {
                goto(s, Pc::C1);
                "planned".into()
            }
        }
        Pc::NothingToCarry => {
            if s.head != Head::Attached && head_locked(s) {
                return format!("{label}: {HEAD_LOCKED}");
            }
            let n = pr.plan.as_ref().expect("planned").n;
            s.head = Head::Attached;
            s.files_at = n;
            s.attach_entry = Some(n);
            if s.record.is_some_and(|r| r.stop == Stop::SetBack) {
                s.record = None;
            }
            if s.marker.is_some_and(|m| m.phase == Phase::MovingOn) {
                s.marker = None;
            }
            end(s);
            "attached; nothing to carry".into()
        }
        Pc::C1 => {
            s.carries += 1;
            s.rwv_wrote = 0;
            let b = Backup {
                f: s.f.clone(),
                ix: s.ix.clone(),
                plan: pr.plan.clone(),
            };
            let held = !s.k_written.insert(b.clone());
            let reused = held && !cfg.mutants.k_always_new;
            s.k_twice |= held && !reused;
            s.backups.push(b);
            let k = (s.backups.len() - 1) as u8;
            proc(s).k = Some(k);
            goto(s, Pc::C2);
            if reused {
                format!("restore point K#{k}: the K a killed run kept of this state, reused")
            } else {
                format!("restore point K#{k}")
            }
        }
        Pc::C2 => {
            s.marker = Some(Marker {
                op: Operation::Carry,
                phase: Phase::Planned,
                k: pr.k.expect("K taken"),
                keep_first: None,
                recovering: false,
                failed: false,
            });
            goto(s, Pc::C3);
            "marker Planned".into()
        }
        Pc::C3 => {
            if head_locked(s) {
                return format!("{label}: {HEAD_LOCKED}");
            }
            s.head = Head::Detached(pr.o);
            goto(s, Pc::C4);
            format!("set back: HEAD detached at {:?}", pr.o)
        }
        Pc::C4 => {
            if let Some(m) = s.marker.as_mut() {
                m.phase = Phase::Writing;
            }
            if cfg.mutants.k2_before_c6 {
                keep_snapshot(s);
            }
            goto(s, first_planned(pr.plan.as_ref().expect("planned")));
            "marker Writing".into()
        }
        Pc::C5(i) => {
            let pl = pr.plan.clone().expect("planned");
            let p = i as usize;
            let due = match pr.c5_due {
                Some(d) => d,
                None => match c5_compare(&pl, s, cfg) {
                    Some(d) => {
                        proc(s).c5_due = Some(d);
                        d
                    }
                    None => {
                        if let Some(m) = s.marker.as_mut() {
                            m.failed = true;
                        }
                        end(s);
                        return format!(
                            "{label}: read-tree refuses, a file it writes changed since the snapshot: StepFailed"
                        );
                    }
                },
            };
            let l = if c5_write(s, &pl, p, due) {
                format!("file {p} := {:?}", pl.ft[p])
            } else {
                format!("file {p} left")
            };
            goto(s, next_planned(&pl, i));
            l
        }
        Pc::C6 => {
            if s.lock {
                if let Some(m) = s.marker.as_mut() {
                    m.failed = true;
                }
                end(s);
                return format!("{label}: index.lock exists: StepFailed, interrupted");
            }
            let pl = pr.plan.clone().expect("planned");
            let rules: Vec<Rule> = (0..P).map(|p| rule(&pl, s, p)).collect();
            if !cfg.mutants.k2_before_c6 && rules.contains(&Rule::StoppedCarryConflict) {
                keep_snapshot(s);
            }
            let mut l = String::from("index written under index.lock");
            for (p, r) in rules.iter().enumerate() {
                match r {
                    Rule::WriteAtInput => {
                        if index_class(&pl, p, &s.ix[p]) == Standing::Input {
                            s.ix[p] = pl.it[p].clone();
                            s.rwv_wrote |= index_bit(p);
                        }
                    }
                    Rule::StoppedCarryConflict => {
                        s.ix[p] = stopped_carry_stages(&pl, s, p);
                        s.rwv_wrote |= index_bit(p);
                        l = format!("{l}; path {p} stopped-carry conflict {:?}", s.ix[p]);
                    }
                    Rule::Unplanned | Rule::Resolved => {}
                }
            }
            goto(s, Pc::C7);
            l
        }
        Pc::C7 => {
            if let Some(m) = s.marker.as_mut() {
                m.phase = Phase::Written;
            }
            goto(s, Pc::C8a);
            "marker Written".into()
        }
        Pc::C8a => {
            if let Some(m) = s.marker.as_mut() {
                m.phase = Phase::Attaching;
            } else {
                s.marker = Some(Marker {
                    op: Operation::Carry,
                    phase: Phase::Attaching,
                    k: pr.k.expect("K named"),
                    keep_first: None,
                    recovering: false,
                    failed: false,
                });
            }
            goto(s, Pc::C8b);
            "marker Attaching".into()
        }
        Pc::C8b => {
            let pl = pr.plan.clone().expect("planned");
            if s.head != Head::Detached(pl.n) && head_locked(s) {
                return format!("{label}: {HEAD_LOCKED}");
            }
            if s.b == Some(pl.n) && !s.elsewhere {
                s.head = Head::Attached;
                s.files_at = pl.n;
                s.attach_entry = Some(pl.n);
                goto(s, Pc::C8bVerify);
                "symbolic-ref HEAD B".into()
            } else {
                decide_detached(s, &pl)
            }
        }
        Pc::C8bVerify => {
            let pl = pr.plan.clone().expect("planned");
            if s.b == Some(pl.n) && !s.elsewhere && s.head == Head::Attached {
                proc(s).stop = Some(Stop::Done);
                goto(s, Pc::C9);
                "attach verified".into()
            } else {
                if head_locked(s) {
                    return format!("{label}: {HEAD_LOCKED}");
                }
                let l = decide_detached(s, &pl);
                format!("raced: {l}")
            }
        }
        Pc::C9 => {
            let stop = pr.stop.expect("C9 records a decided end");
            let at = pr.plan.as_ref().expect("planned").n;
            s.record = Some(Record {
                stop,
                k: pr.k.expect("K named"),
                at,
            });
            goto(s, Pc::C10);
            format!("checkout record {stop:?}")
        }
        Pc::C10 => {
            s.marker = None;
            if pr.stop == Some(Stop::Done) {
                goto(s, Pc::Print);
            } else {
                end(s);
            }
            "unmarked".into()
        }
        Pc::Print => {
            s.record = None;
            end(s);
            "report printed; record released".into()
        }
        Pc::RecoverMarked => {
            if let Some(m) = s.marker.as_mut() {
                m.recovering = true;
            }
            goto(s, Pc::Recover);
            "marker records recovering".into()
        }
        Pc::Recover => recover(s),
        Pc::WalkKeep => {
            s.walkaways += 1;
            s.backups.push(Backup {
                f: s.f.clone(),
                ix: s.ix.clone(),
                plan: None,
            });
            proc(s).keep_first = Some((s.backups.len() - 1) as u8);
            goto(s, Pc::WalkMark);
            "keep-first restore point".into()
        }
        Pc::WalkMark => {
            let k = pr.k.expect("K named");
            s.marker = Some(if cfg.mutants.walkaway_marks_planned {
                Marker {
                    op: Operation::Carry,
                    phase: Phase::Planned,
                    k,
                    keep_first: None,
                    recovering: false,
                    failed: false,
                }
            } else {
                Marker {
                    op: Operation::RestoreBackup,
                    phase: Phase::PuttingBack,
                    k,
                    keep_first: pr.keep_first,
                    recovering: false,
                    failed: false,
                }
            });
            goto(s, Pc::WalkFiles(0));
            "marker PuttingBack".into()
        }
        Pc::WalkFiles(i) => {
            let p = i as usize;
            let kb = s.backups[pr.k.expect("K named") as usize].clone();
            let kf = s.backups[pr.keep_first.expect("keep-first taken") as usize].clone();
            let l = if s.f[p] == kf.f[p] && s.f[p] != kb.f[p] {
                s.f[p] = kb.f[p].clone();
                s.rwv_wrote &= !file_bit(p);
                format!("file {p} := K's {:?}", kb.f[p])
            } else if s.f[p] == kb.f[p] {
                format!("file {p} at K's")
            } else {
                format!("file {p} changed since keep-first: left")
            };
            goto(
                s,
                if p + 1 < P {
                    Pc::WalkFiles(i + 1)
                } else {
                    Pc::WalkIndex
                },
            );
            l
        }
        Pc::WalkIndex => {
            if s.lock {
                if let Some(m) = s.marker.as_mut() {
                    m.failed = true;
                }
                end(s);
                return format!("{label}: index.lock exists: StepFailed");
            }
            let kb = s.backups[pr.k.expect("K named") as usize].clone();
            let kf = s.backups[pr.keep_first.expect("keep-first taken") as usize].clone();
            for p in 0..P {
                if s.ix[p] == kf.ix[p] || cfg.mutants.restore_index_unchecked {
                    s.ix[p] = kb.ix[p].clone();
                    s.rwv_wrote &= !index_bit(p);
                }
            }
            goto(s, Pc::WalkHead);
            "next-commit entries put back where at keep-first".into()
        }
        Pc::WalkHead => {
            if head_locked(s) {
                return format!("{label}: {HEAD_LOCKED}");
            }
            let o = plan_of(s, pr.k.expect("K named")).o;
            s.head = Head::Detached(o);
            s.files_at = o;
            goto(s, Pc::WalkRecord);
            format!("HEAD detached at {o:?}")
        }
        Pc::WalkRecord => {
            let k = pr.k.expect("K named");
            let o = plan_of(s, k).o;
            s.record = Some(Record {
                stop: Stop::SetBack,
                k,
                at: o,
            });
            goto(s, Pc::WalkUnmark);
            "set-back record".into()
        }
        Pc::WalkUnmark => {
            s.marker = None;
            end(s);
            "unmarked".into()
        }
        Pc::Abandon => {
            if s.marker.is_some() {
                s.marker = None;
                end(s);
                "marker removed; checkout as it stands; K listed".into()
            } else {
                end(s);
                "nothing interrupted".into()
            }
        }
        Pc::DoctorFix => {
            let l = match s.record {
                Some(r) if r.stop == Stop::Done => {
                    s.record = None;
                    "done record printed and released"
                }
                Some(_) if ended_outside(s) && cfg.mutants.fix_leaves_ended_outside => {
                    "stop ended outside: left"
                }
                Some(_) if ended_outside(s) => {
                    s.record = None;
                    "stop ended outside: released"
                }
                _ if s.marker.is_some() => "interrupted: names the recovering verb",
                _ => "nothing",
            };
            end(s);
            l.into()
        }
    };
    format!("{label}: {what}")
}

fn child_step(s: &mut S) -> String {
    let c = s.child.clone().expect("a running child");
    let p = c.next as usize;
    let l = if c5_write(s, &c.plan, p, c.due) {
        format!("git child left running writes file {p}")
    } else {
        format!("git child left running skips file {p}")
    };
    match (p + 1..P).find(|q| c.plan.planned[*q]) {
        Some(q) => s.child.as_mut().expect("running").next = q as u8,
        None => s.child = None,
    }
    l
}

fn label_verb(v: Verb) -> &'static str {
    match v {
        Verb::MergeEditedDrift => "rwv doctor --fix --merge-edited-drift",
        Verb::WalkAway => "rwv restore-point restore <K> --whole",
        Verb::AbandonInterrupted => "rwv doctor --fix --abandon-interrupted",
        Verb::DoctorFix => "rwv doctor --fix",
    }
}

fn run_verb(s: &S, v: Verb) -> (S, String) {
    let mut t = s.clone();
    t.proc = Some(new_proc(v, Pc::Start, Commit::O));
    (t, format!("operator runs {}", label_verb(v)))
}

fn rwv_moves(s: &S, cfg: &Cfg) -> Vec<(S, String)> {
    let mut out = Vec::new();
    let Some(pr) = &s.proc else {
        for v in [
            Verb::MergeEditedDrift,
            Verb::WalkAway,
            Verb::AbandonInterrupted,
            Verb::DoctorFix,
        ] {
            let relevant = match v {
                Verb::MergeEditedDrift | Verb::DoctorFix => true,
                Verb::WalkAway => s.marker.is_some() || s.record.is_some(),
                Verb::AbandonInterrupted => s.marker.is_some(),
            };
            if relevant {
                out.push(run_verb(s, v));
            }
        }
        return out;
    };
    let mut t = s.clone();
    let l = step(&mut t, cfg);
    out.push((t, l));
    let mut k = s.clone();
    k.proc = None;
    out.push((k, "KILL rwv and its git".into()));
    let at = out.len() - 1;
    match pr.pc {
        Pc::C5(i) => {
            let pl = pr.plan.as_ref().expect("planned");
            if let Some(due) = pr.c5_due.or_else(|| c5_compare(pl, s, cfg)) {
                if due.0 & file_bit(i as usize) != 0 {
                    let mut d = s.clone();
                    c5_write(&mut d, pl, i as usize, due);
                    d.f[i as usize] = C::Debris;
                    d.proc = None;
                    out.push((d, format!("KILL inside file {i}'s write (debris)")));
                }
                let mut c = s.clone();
                c.proc = None;
                c.child = Some(Child {
                    plan: pl.clone(),
                    next: i,
                    due,
                });
                out.push((c, "KILL rwv alone; its git runs on".into()));
            }
        }
        Pc::C3 | Pc::C8b | Pc::C8bVerify | Pc::NothingToCarry | Pc::WalkHead
            if !s.head_lock && writes_head(s, pr) =>
        {
            let mut d = s.clone();
            d.head_lock = true;
            d.proc = None;
            out.push((d, "KILL inside the write of HEAD (HEAD.lock left)".into()));
        }
        Pc::C6 | Pc::WalkIndex if !s.lock => {
            let mut d = s.clone();
            d.lock = true;
            d.proc = None;
            out.push((
                d,
                "KILL inside the locked index write (index.lock left)".into(),
            ));
        }
        Pc::WalkFiles(i) => {
            let p = i as usize;
            let kf = pr.keep_first.map(|x| &s.backups[x as usize]);
            if kf.is_some_and(|kf| s.f[p] == kf.f[p])
                && s.f[p] != s.backups[pr.k.expect("K") as usize].f[p]
            {
                let mut d = s.clone();
                d.f[p] = C::Debris;
                d.rwv_wrote |= file_bit(p);
                d.proc = None;
                out.push((d, format!("KILL inside file {p}'s put-back (debris)")));
            }
        }
        _ => {}
    }
    for (t, _) in out.iter_mut().skip(at) {
        t.kills += 1;
    }
    out
}

/// Whether the step at `pr.pc` writes HEAD, so a kill can fall inside that
/// write.
fn writes_head(s: &S, pr: &Proc) -> bool {
    let n = pr.plan.as_ref().map(|pl| pl.n);
    match pr.pc {
        Pc::C3 | Pc::WalkHead => true,
        Pc::NothingToCarry => s.head != Head::Attached,
        Pc::C8b => n.is_some_and(|n| s.head != Head::Detached(n)),
        Pc::C8bVerify => n.is_some_and(|n| !(s.b == Some(n) && !s.elsewhere)),
        _ => false,
    }
}

fn operator(s: &S, cfg: &Cfg, advised: bool) -> Vec<(S, String)> {
    let mut out = Vec::new();
    if s.unanchors_left > 0 && s.proc.is_none() {
        let named = s
            .marker
            .into_iter()
            .flat_map(|m| m.keep_first.into_iter().chain([m.k]))
            .chain(s.record.map(|r| r.k));
        for k in named {
            if !s.unanchored.contains(&k) {
                let mut t = s.clone();
                t.unanchored.insert(k);
                t.unanchors_left -= 1;
                t.verb_since_unanchor = false;
                out.push((t, format!("operator deletes the restore point ref of K{k}")));
            }
        }
    }
    if s.edits_left > 0 && cfg.deletes {
        for p in 0..P {
            if s.f[p] != C::Abs {
                let mut t = s.clone();
                t.f[p] = C::Abs;
                t.rwv_wrote &= !file_bit(p);
                t.edits_left -= 1;
                out.push((t, format!("operator deletes file {p}")));
            }
        }
    }
    if s.edits_left > 0 {
        for p in 0..P {
            for bit in [false, true] {
                let mut t = s.clone();
                t.f[p] = C::T(t.next_id, bit);
                t.rwv_wrote &= !file_bit(p);
                t.obl.insert(t.next_id);
                t.next_id += 1;
                t.edits_left -= 1;
                out.push((
                    t,
                    format!(
                        "operator edits file {p} to T{}{}",
                        s.next_id,
                        if bit { "!" } else { "" }
                    ),
                ));
            }
        }
    }
    for p in 0..P {
        if s.ix[p] != Idx::Stage0(s.f[p].clone()) && !s.lock {
            let mut t = s.clone();
            t.ix[p] = Idx::Stage0(t.f[p].clone());
            t.rwv_wrote &= !index_bit(p);
            out.push((t, format!("operator git add {p}")));
        }
    }
    if s.resets_left > 0 && !s.lock && !s.head_lock {
        let at = match s.head {
            Head::Attached => s.b,
            Head::Detached(Commit::Other) => None,
            Head::Detached(c) => Some(c),
        };
        if let Some(c) = at {
            let mut t = s.clone();
            for p in 0..P {
                t.f[p] = cfg.shape.content(c, p);
                t.ix[p] = Idx::Stage0(cfg.shape.content(c, p));
            }
            t.files_at = c;
            t.rwv_wrote = 0;
            t.resets_left -= 1;
            out.push((t, "operator git reset --hard".into()));
        }
        if s.head != Head::Detached(Commit::Other) {
            let mut t = s.clone();
            t.head = Head::Detached(Commit::Other);
            t.attach_entry = None;
            t.resets_left -= 1;
            out.push((t, "operator moves HEAD (commit or checkout)".into()));
        }
        if let Some(r) = s
            .record
            .filter(|r| r.stop != Stop::Done && s.head == Head::Detached(Commit::Other))
        {
            let mut t = s.clone();
            t.head = Head::Detached(r.at);
            t.attach_entry = None;
            t.resets_left -= 1;
            out.push((t, "operator checks out the stop's commit again".into()));
        }
    }
    if s.lock {
        let mut t = s.clone();
        t.lock = false;
        out.push((t, "operator removes index.lock (advised)".into()));
    }
    if s.head_lock {
        let mut t = s.clone();
        t.head_lock = false;
        out.push((t, "operator removes HEAD.lock (advised)".into()));
    }
    if s.seat_left > 0 {
        if s.b == Some(Commit::N) {
            let mut t = s.clone();
            t.b = Some(Commit::N2);
            t.seat_left -= 1;
            out.push((t, "other seat moves B N -> N2".into()));
        }
        if s.b.is_some() {
            let mut t = s.clone();
            t.b = None;
            t.seat_left -= 1;
            out.push((t, "other seat deletes B".into()));
        }
        if !s.elsewhere && s.head != Head::Attached {
            let mut t = s.clone();
            t.elsewhere = true;
            t.seat_left -= 1;
            out.push((t, "other seat checks out B".into()));
        }
    }
    if advised {
        out.extend(advised_moves(s));
    }
    out
}

fn advised_moves(s: &S) -> Vec<(S, String)> {
    let mut out = Vec::new();
    if s.b.is_none() {
        let n = s
            .marker
            .map(|m| m.k)
            .or(s.record.map(|r| r.k))
            .map_or(Commit::N, |k| plan_of(s, k).n);
        let mut t = s.clone();
        t.b = Some(n);
        out.push((t, "operator recreates B at N (advised)".into()));
    }
    if s.elsewhere {
        let mut t = s.clone();
        t.elsewhere = false;
        out.push((t, "operator frees B in the other checkout (advised)".into()));
    }
    out
}

fn release_own_obligations(prev: &S, t: &mut S) {
    let pres = present(t);
    t.obl = t
        .obl
        .iter()
        .copied()
        .filter(|i| pres.contains(i) || !prev.obl.contains(i))
        .collect();
}

fn normalize(s: &mut S) {
    let mut live: Vec<u8> = Vec::new();
    for x in [
        s.marker.map(|m| m.k),
        s.marker.and_then(|m| m.keep_first),
        s.record.map(|r| r.k),
        s.proc.as_ref().and_then(|p| p.k),
        s.proc.as_ref().and_then(|p| p.keep_first),
    ]
    .into_iter()
    .flatten()
    {
        if !live.contains(&x) {
            live.push(x);
        }
    }
    live.sort();
    let old = std::mem::take(&mut s.backups);
    let mut map = [u8::MAX; 64];
    for (i, b) in old.into_iter().enumerate() {
        if live.contains(&(i as u8)) {
            map[i] = s.backups.len() as u8;
            s.backups.push(b);
        } else {
            ids_of(&b.f, &b.ix, &mut s.kept);
            if let Some(pl) = &b.plan {
                for p in 0..P {
                    ids(&pl.ft[p], &mut s.kept);
                    ids_idx(&pl.it[p], &mut s.kept);
                }
            }
        }
    }
    let re = |x: &mut u8| *x = map[*x as usize];
    if let Some(m) = s.marker.as_mut() {
        re(&mut m.k);
        if let Some(kf) = m.keep_first.as_mut() {
            re(kf);
        }
    }
    if let Some(r) = s.record.as_mut() {
        re(&mut r.k);
    }
    if let Some(p) = s.proc.as_mut() {
        if let Some(k) = p.k.as_mut() {
            re(k);
        }
        if let Some(kf) = p.keep_first.as_mut() {
            re(kf);
        }
    }
}

fn loss(s: &S) -> Vec<u8> {
    let pres = present(s);
    s.obl
        .iter()
        .copied()
        .filter(|i| !pres.contains(i))
        .collect()
}

/// A marker at `Planned` tells `recover` nothing of the carry it names was
/// written; no component a carry or its walk-away wrote may stand then.
fn planned_truthful(s: &S) -> bool {
    let Some(m) = s.marker else { return true };
    s.proc.is_some() || m.op != Operation::Carry || m.phase != Phase::Planned || s.rwv_wrote == 0
}

fn goal(s: &S) -> bool {
    s.proc.is_none()
        && s.child.is_none()
        && s.marker.is_none()
        && s.record.is_none()
        && !s.lock
        && !s.head_lock
}

pub struct CarryModel {
    cfg: Cfg,
    recovers: std::cell::RefCell<std::collections::HashMap<u64, usize>>,
}

impl CarryModel {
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

    fn expand(&self, s: &S) -> Vec<(S, String)> {
        let mut from = s.clone();
        from.overwrote_in_window = false;
        let s = &from;
        let mut out = rwv_moves(s, &self.cfg);
        if s.child.is_some() {
            let mut t = s.clone();
            let l = child_step(&mut t);
            out.push((t, l));
        }
        if ended_outside(s) && self.cfg.mutants.fix_from_elsewhere_releases {
            let mut t = s.clone();
            t.record = None;
            out.push((
                t,
                "operator runs rwv doctor --fix in another workspace: stop ended outside: released"
                    .into(),
            ));
        }
        if s.proc.is_none() || self.cfg.concurrent {
            for (mut t, l) in operator(s, &self.cfg, false) {
                release_own_obligations(s, &mut t);
                out.push((t, l));
            }
        }
        for (t, _) in out.iter_mut() {
            if t.overwrote_in_window {
                let pres = present(t);
                t.obl.retain(|i| pres.contains(i));
            }
            normalize(t);
        }
        out
    }

    /// The recovery an operator follows from the advice: no kills, no new
    /// edits, every advised step.
    fn drive(&self, start: &S) -> Result<usize, (Vec<String>, String)> {
        let mut s = start.clone();
        let mut seen = BTreeSet::new();
        let mut trace = Vec::new();
        let mut moved = false;
        let mut in_the_way = false;
        let mut path = Vec::new();
        for n in 0..400 {
            if goal(&s) {
                return Ok(self.remember(&path, n));
            }
            let key = crate::explore::fingerprint(&(&s, moved, in_the_way));
            let known = self.recovers.borrow().get(&key).copied();
            if let Some(rest) = known {
                return Ok(self.remember(&path, n + rest));
            }
            path.push(key);
            if !seen.insert((s.clone(), moved, in_the_way)) {
                return Err((trace, "cycle: the advised recovery revisits a state".into()));
            }
            let (mut t, l) = if s.proc.is_some() {
                let mut t = s.clone();
                let l = step(&mut t, &self.cfg);
                if t.proc.is_none() && s.proc.as_ref().is_some_and(|p| p.refused_moved)
                    || l.ends_with("refused Moved")
                {
                    moved = true;
                }
                in_the_way |= l.ends_with("held InTheWay");
                (t, l)
            } else if s.child.is_some() {
                let mut t = s.clone();
                let l = child_step(&mut t);
                (t, l)
            } else if s.lock {
                let mut t = s.clone();
                t.lock = false;
                (t, "operator removes index.lock (advised)".into())
            } else if s.head_lock && !self.cfg.mutants.head_lock_unadvised {
                let mut t = s.clone();
                t.head_lock = false;
                (t, "operator removes HEAD.lock (advised)".into())
            } else if let Some(m) = advised_moves(&s).into_iter().next() {
                m
            } else if in_the_way {
                in_the_way = false;
                let mut t = s.clone();
                for p in (0..P).filter(|p| untracked(&s, *p)) {
                    ids(&t.f[p], &mut t.kept);
                    t.f[p] = C::Abs;
                }
                (
                    t,
                    "operator moves what stands in the way elsewhere (advised)".into(),
                )
            } else if s.marker.is_some_and(|m| m.op == Operation::RestoreBackup) {
                run_verb(&s, Verb::WalkAway)
            } else if s.marker.is_some() && moved {
                moved = false;
                run_verb(&s, Verb::AbandonInterrupted)
            } else if s.marker.is_none()
                && unmerged(&s.ix)
                && s.record.is_none_or(|r| r.stop != Stop::Done)
            {
                let mut t = s.clone();
                for p in 0..P {
                    if matches!(t.ix[p], Idx::Unmerged(..)) {
                        t.ix[p] = Idx::Stage0(t.f[p].clone());
                        t.rwv_wrote &= !index_bit(p);
                    }
                }
                release_own_obligations(&s, &mut t);
                (
                    t,
                    "operator resolves the conflicts and marks them resolved".into(),
                )
            } else if ended_outside(&s) {
                run_verb(&s, Verb::DoctorFix)
            } else if s.marker.is_some() || s.record.is_some() {
                run_verb(&s, Verb::MergeEditedDrift)
            } else {
                return Err((trace, "stuck: no advised verb applies".into()));
            };
            if t.overwrote_in_window {
                let pres = present(&t);
                t.obl.retain(|i| pres.contains(i));
                t.overwrote_in_window = false;
            }
            normalize(&mut t);
            trace.push(l);
            let lost = loss(&t);
            if !lost.is_empty() {
                return Err((trace, format!("LOSS during recovery of T{lost:?}")));
            }
            s = t;
        }
        Err((trace, "no convergence in 400 steps".into()))
    }
}

impl Model for CarryModel {
    type State = S;

    fn budget(&self, s: &S) -> crate::explore::Budget {
        let c = &self.cfg;
        [
            c.carries.saturating_sub(s.carries),
            c.walkaways.saturating_sub(s.walkaways),
            c.kills.saturating_sub(s.kills),
            s.edits_left,
            s.seat_left,
            s.resets_left,
            s.unanchors_left,
            0,
        ]
    }

    fn set_budget(&self, s: &mut S, b: crate::explore::Budget) {
        let c = &self.cfg;
        s.carries = c.carries - b[0];
        s.walkaways = c.walkaways - b[1];
        s.kills = c.kills - b[2];
        s.edits_left = b[3];
        s.seat_left = b[4];
        s.resets_left = b[5];
        s.unanchors_left = b[6];
    }

    fn canonical(&self, s: &mut S) {
        use crate::content::{rename, rename_idx};
        fn plan(pl: &mut Plan, r: &mut Renaming) {
            for p in 0..P {
                rename(&mut pl.tw[p], r);
                rename(&mut pl.ti[p], r);
                rename(&mut pl.ft[p], r);
                rename_idx(&mut pl.it[p], r);
            }
        }
        fn backup(b: &mut Backup, r: &mut Renaming) {
            for p in 0..P {
                rename(&mut b.f[p], r);
                rename_idx(&mut b.ix[p], r);
            }
            if let Some(pl) = b.plan.as_mut() {
                plan(pl, r);
            }
        }
        let obl = s.obl.clone();
        s.kept.retain(|t| obl.contains(t));
        let mut r = Renaming::default();
        for p in 0..P {
            rename(&mut s.f[p], &mut r);
            rename_idx(&mut s.ix[p], &mut r);
        }
        for b in s.backups.iter_mut() {
            backup(b, &mut r);
        }
        if let Some(pl) = s.proc.as_mut().and_then(|p| p.plan.as_mut()) {
            plan(pl, &mut r);
        }
        if let Some(c) = s.child.as_mut() {
            plan(&mut c.plan, &mut r);
        }
        let named: BTreeSet<u8> = s.obl.union(&s.kept).copied().collect();
        let mut written: Vec<(Backup, Backup)> = std::mem::take(&mut s.k_written)
            .into_iter()
            .filter(|b| backup_ids(b).iter().all(|i| r.met(*i) || named.contains(i)))
            .map(|b| {
                let mut shape = b.clone();
                backup(&mut shape, &mut Renaming::default());
                (shape, b)
            })
            .collect();
        written.sort();
        for (_, mut b) in written {
            backup(&mut b, &mut r);
            s.k_written.insert(b);
        }
        let mut both: BTreeSet<u8> = s.obl.intersection(&s.kept).copied().collect();
        r.set(&mut both);
        r.set(&mut s.obl);
        r.set(&mut s.kept);
        s.next_id = r.next();
    }

    fn initial(&self) -> Vec<(S, String)> {
        let cfgs = initial_edits();
        let (f0, f1) = self.cfg.init;
        let mut out = Vec::new();
        for (i0, (n0, c0)) in cfgs.iter().enumerate() {
            for (i1, (n1, c1)) in cfgs.iter().enumerate() {
                if f0.is_some_and(|f| f != i0) || f1.is_some_and(|f| f != i1) {
                    continue;
                }
                let shape = self.cfg.shape;
                let mut f: [C; P] = std::array::from_fn(|p| shape.content(Commit::O, p));
                let mut ix: [Idx; P] =
                    std::array::from_fn(|p| Idx::Stage0(shape.content(Commit::O, p)));
                let mut obl = BTreeSet::new();
                for (p, c) in [(0usize, c0), (1usize, c1)] {
                    let (w, i) = c((p * 2) as u8);
                    if w != C::Abs {
                        ids(&w, &mut obl);
                        f[p] = w;
                    }
                    if i != C::Abs {
                        ids(&i, &mut obl);
                        ix[p] = Idx::Stage0(i);
                    }
                }
                let s = S {
                    f,
                    ix,
                    head: Head::Attached,
                    files_at: Commit::O,
                    b: Some(Commit::N),
                    elsewhere: false,
                    attach_entry: None,
                    marker: None,
                    record: None,
                    lock: false,
                    head_lock: false,
                    overwrote_in_window: false,
                    backups: vec![],
                    kept: BTreeSet::new(),
                    carries: 0,
                    walkaways: 0,
                    kills: 0,
                    rwv_wrote: 0,
                    proc: Some(new_proc(Verb::MergeEditedDrift, Pc::Start, Commit::O)),
                    child: None,
                    obl,
                    next_id: 4,
                    edits_left: self.cfg.edits,
                    seat_left: self.cfg.seat,
                    resets_left: self.cfg.resets,
                    unanchored: BTreeSet::new(),
                    unanchors_left: self.cfg.unanchors,
                    verb_since_unanchor: false,
                    k_written: BTreeSet::new(),
                    k_twice: false,
                };
                out.push((s, format!("{n0} / {n1}")));
            }
        }
        out
    }

    fn successors(&self, s: &S) -> Vec<(S, String)> {
        self.expand(s)
    }

    fn check(&self, t: &S, label: &str) -> Vec<Violation> {
        let mut v = Vec::new();
        if t.proc.is_none() && t.verb_since_unanchor && !t.unanchored.is_empty() {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "a verb met a K whose restore point ref was gone and left it unanchored"
                    .into(),
                recovery: None,
            });
        }
        if t.k_twice {
            v.push(Violation {
                kind: "DUPLICATE-K",
                key: "C1 wrote a second K of a state a K already keeps".into(),
                recovery: None,
            });
        }
        let lost = loss(t);
        if !lost.is_empty() {
            v.push(Violation {
                kind: "LOSS",
                key: label.split(':').next().unwrap_or(label).to_string(),
                recovery: None,
            });
        }
        if !planned_truthful(t) {
            v.push(Violation {
                kind: "PLANNED-UNTRUTHFUL",
                key: "marker Planned while carry writes stand".into(),
                recovery: None,
            });
        }
        if t.overwrote_in_window {
            v.push(Violation {
                kind: "PARITY-WRITE-WINDOW",
                key: "an edit after read-tree's compare, before its write of that file".into(),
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
        kind == "LOSS" || kind == "RACE"
    }

    fn counts_against(&self, kind: &str) -> bool {
        kind != "PARITY-WRITE-WINDOW"
    }

    fn recovery(&self, t: &S) -> Option<Result<usize, Violation>> {
        if t.proc.is_some() || !loss(t).is_empty() {
            return None;
        }
        Some(self.drive(t).map_err(|(tr, why)| Violation {
            kind: "RECOVERY-FAILS",
            key: why.split(" of T").next().unwrap_or(&why).to_string(),
            recovery: Some(tr),
        }))
    }

    fn pruned(&self, t: &S) -> bool {
        t.carries > self.cfg.carries || t.walkaways > self.cfg.walkaways || t.kills > self.cfg.kills
    }

    fn show(&self, s: &S) -> String {
        format!(
            "files {:?} index {:?} HEAD {:?} files-at {:?} B {:?}{} marker {:?} record {:?}{}{}{} restore points {} kept {:?} obl {:?}",
            s.f,
            s.ix,
            s.head,
            s.files_at,
            s.b,
            if s.elsewhere { " (elsewhere)" } else { "" },
            s.marker.map(|m| (m.op, m.phase, m.k, m.recovering, m.failed)),
            s.record.map(|r| (r.stop, r.k, r.at)),
            if s.lock { " index.lock" } else { "" },
            if s.head_lock { " HEAD.lock" } else { "" },
            if s.child.is_some() { " git-child-running" } else { "" },
            s.backups.len(),
            s.kept,
            s.obl
        )
    }
}

/// Every step of the carry's and the walk-away's tables some program
/// counter runs, and only those.
pub fn steps_run() -> BTreeSet<(Operation, &'static str)> {
    let pcs = [
        Pc::Start,
        Pc::C0,
        Pc::NothingToCarry,
        Pc::C1,
        Pc::C2,
        Pc::C3,
        Pc::C4,
        Pc::C5(0),
        Pc::C6,
        Pc::C7,
        Pc::C8a,
        Pc::C8b,
        Pc::C8bVerify,
        Pc::C9,
        Pc::C10,
        Pc::Print,
        Pc::RecoverMarked,
        Pc::Recover,
        Pc::WalkKeep,
        Pc::WalkMark,
        Pc::WalkFiles(0),
        Pc::WalkIndex,
        Pc::WalkHead,
        Pc::WalkRecord,
        Pc::WalkUnmark,
        Pc::Abandon,
        Pc::DoctorFix,
    ];
    let set: BTreeSet<_> = pcs.into_iter().filter_map(table_step).collect();
    for (op, name) in &set {
        tables::step(*op, name);
    }
    set
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Cfg {
        Cfg {
            concurrent: true,
            edits: 2,
            seat: 0,
            resets: 0,
            carries: 2,
            walkaways: 1,
            kills: 2,
            unanchors: 0,
            shape: Shape::Edits,
            deletes: false,
            init: (Some(0), Some(0)),
            mutants: Mutants::default(),
        }
    }

    #[test]
    fn the_explored_steps_are_the_tables_steps_but_the_unchecked_read() {
        let run = steps_run();
        for op in [Operation::Carry, Operation::RestoreBackup] {
            for st in tables::steps(op) {
                let expected =
                    st.name != "C5v" && !(op == Operation::RestoreBackup && st.name == "N");
                assert_eq!(run.contains(&(op, st.name)), expected, "{op:?} {}", st.name);
            }
        }
    }

    fn run(m: &CarryModel, s: &mut S, pick: &[&str]) {
        for want in pick {
            let next = m.successors(s);
            let (t, _) = next
                .into_iter()
                .find(|(_, l)| l.contains(want))
                .unwrap_or_else(|| panic!("no move {want} from {}", m.show(s)));
            assert!(
                loss(&t).is_empty(),
                "{want} lost {:?}: {}",
                loss(&t),
                m.show(&t)
            );
            *s = t;
        }
    }

    fn f1_scenario(mutants: Mutants) -> Vec<u8> {
        let m = CarryModel::new(Cfg { mutants, ..cfg() });
        let mut s = m.initial().remove(0).0;
        run(
            &m,
            &mut s,
            &["Start", "C0", "C1", "C2", "C3", "C4", "C5(0)", "C5(1)"],
        );
        run(&m, &mut s, &["edits file 0 to T4"]);
        run(&m, &mut s, &["git add 0", "edits file 0 to T5"]);
        let next = m.successors(&s);
        let (t, _) = next
            .into_iter()
            .find(|(_, l)| l.contains("C6"))
            .expect("C6 runs");
        loss(&t)
    }

    #[test]
    fn a_version_staged_during_the_file_writes_survives_c6() {
        assert_eq!(f1_scenario(Mutants::default()), Vec::<u8>::new());
    }

    #[test]
    fn deciding_k2_before_c6_loses_the_version_staged_during_the_file_writes() {
        let lost = f1_scenario(Mutants {
            k2_before_c6: true,
            ..Mutants::default()
        });
        assert_eq!(lost, vec![4]);
    }
}
