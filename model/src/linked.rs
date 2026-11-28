//! Creates and removes of linked checkouts made as steps of an operation:
//! alignment's creates inside the operation's record, a prune's removals,
//! and a retire's removals ahead of deleting the workweave. Each write is
//! journaled before it runs and its marker carries the operation's key, so
//! the operation's `--continue` finishes its own interrupted writes and its
//! `rwv abort` leaves its own interrupted removal as the removal left it,
//! then makes the checkout again. A marker another call left, keyed to
//! another operation or to none, refuses `Interrupted` until `rwv doctor
//! --fix` finishes it.
//!
//! Two slots, one file each. The operator edits a checkout's file between
//! any two steps once rwv is killed (and while it runs, with
//! `--concurrent`); a version the operator typed is what the loss check
//! follows into the checkouts and the restore points the removals keep first.

use std::collections::BTreeSet;

use crate::explore::{Budget, Model, Renaming, Violation};
use crate::tables::{self, Operation};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Act {
    Create,
    Remove,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Plan {
    /// Alignment makes both checkouts.
    Align,
    /// The operation removes both checkouts.
    Prune,
    /// Alignment makes one and the operation removes the other.
    Mixed,
    /// A retire removes both, then deletes the workweave.
    Retire,
}

impl Plan {
    pub fn parse(s: &str) -> Option<Plan> {
        Some(match s {
            "align" => Plan::Align,
            "prune" => Plan::Prune,
            "mixed" => Plan::Mixed,
            "retire" => Plan::Retire,
            _ => return None,
        })
    }

    fn act(self, i: usize) -> Act {
        match (self, i) {
            (Plan::Align, _) | (Plan::Mixed, 0) => Act::Create,
            (Plan::Prune | Plan::Retire, _) | (Plan::Mixed, _) => Act::Remove,
        }
    }
}

/// The interrupted write another call left on the second slot.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Left {
    Nothing,
    OtherOp,
    Unkeyed,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// `--continue` and abort also finish a marker no key names.
    pub unkeyed_recovered: bool,
    /// Abort leaves its own interrupted removal as it stood, edits made
    /// there since the kill in place, instead of finishing it and making
    /// the checkout again.
    pub abort_abandons: bool,
    /// A retire deletes the workweave though a removal failed.
    pub delete_despite_failure: bool,
    /// Abort ends the operation without taking up its own markers.
    pub abort_skips_own: bool,
    /// Alignment's creates run after the record is dropped, unkeyed.
    pub create_after_drop: bool,
    /// Abort leaves gone a checkout the operation removed in full.
    pub abort_leaves_removed: bool,
    /// A call writes, and a recover finishes, beside the git a killed rwv
    /// left running.
    pub no_group_rule: bool,
    /// Abort undoes each write the operation journaled, whether or not it
    /// wrote there.
    pub undo_by_journal: bool,
    /// `rwv doctor --fix` finishes a marker an operation's key names.
    pub doctor_finishes_keyed: bool,
    /// A create unmarks without comparing the files it placed to the
    /// record.
    pub placed_unverified: bool,
    /// A create's recovery checks a file out again over what it holds
    /// without keeping that first.
    pub repair_unkept: bool,
    /// A create's recovery leaves a placed file that is not the record's.
    pub finish_unrepaired: bool,
    /// A create's live verify writes a file unlike the record again with
    /// nothing kept first.
    pub verify_unkept: bool,
    /// The record drop leaves the records of the operation's own writes in
    /// the checkouts it wrote.
    pub release_skips_writes: bool,
    /// The operation's writes in the slot of a workspace it holds only by
    /// lease, the last, go unkeyed.
    pub lease_unkeyed: bool,
}

/// How a create fills its files: by writing every one, or by placing what
/// other checkouts of the store hold first, where a placed file may not
/// match the record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    Written,
    Placed,
    PlacedMismatch,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub plan: Plan,
    pub left: Left,
    pub concurrent: bool,
    pub edits: u8,
    pub kills: u8,
    pub placement: Placement,
    pub mutants: Mutants,
}

const SLOTS: usize = 2;

impl Cfg {
    /// Whether the slot holds a checkout before the operation.
    fn existed(&self, i: usize) -> bool {
        self.plan.act(i) == Act::Remove || i == SLOTS - 1 && self.left != Left::Nothing
    }
}

/// A checkout's file: what rwv writes there, a write a kill cut short, or
/// a version the operator typed.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum F {
    Tgt,
    Torn,
    /// Placed from another checkout, and not the record's bytes.
    Off,
    T(u8),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Key {
    Own,
    OtherOp,
    Unkeyed,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Marker {
    act: Act,
    key: Key,
    /// Whether this operation wrote it: the model's, not the code's.
    ours: bool,
    start: Option<F>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Slot {
    reg: bool,
    file: Option<F>,
    marker: Option<Marker>,
    journaled: bool,
    /// The operation has marked a write here.
    touched: bool,
    /// The record a write under the operation's key left here.
    rec: bool,
    /// The git a kill of rwv alone left running there, and its next step.
    child: Option<(Act, CallPc)>,
}

impl Slot {
    fn whole(&self) -> bool {
        self.reg && matches!(self.file, Some(F::Tgt | F::T(_)))
    }

    /// At the branch's content: what an abort makes again.
    fn pristine(&self) -> bool {
        self.reg && self.file == Some(F::Tgt)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Verb {
    Run,
    Continue,
    Abort,
    DoctorFix,
    /// The operation whose key the left marker carries, continued.
    OtherOp,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum CallPc {
    Hold,
    Keep,
    Mark,
    Register,
    Place,
    Files,
    Verify,
    Repair,
    Deregister,
    Result,
    Unmark,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Pc {
    Start,
    FinishOwn(u8),
    Slot(u8),
    Call(u8, Act, CallPc),
    Undo(u8),
    DeleteWorkweave,
    Drop,
    Late(u8),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Proc {
    verb: Verb,
    pc: Pc,
    failed: bool,
    /// The file as the live call's compare (and a removal's keep-first
    /// restore point) read it.
    seen: Option<F>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Record {
    Running,
    Aborting,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    slots: [Slot; SLOTS],
    record: Option<Record>,
    workweave: bool,
    proc: Option<Proc>,
    kept: BTreeSet<u8>,
    obl: BTreeSet<u8>,
    next_id: u8,
    edits_left: u8,
    kills: u8,
    wrong: Option<&'static str>,
    /// Set on the state a live removal reached by deleting a file changed
    /// after its keep-first read: `git worktree remove --force` racing an
    /// editor does the same.
    window: bool,
    race: bool,
}

/// The table step each call's program counter runs for each write.
pub fn table_step(act: Act, pc: CallPc) -> Option<&'static str> {
    match (act, pc) {
        (Act::Remove, CallPc::Keep) => Some("K"),
        (_, CallPc::Mark) => Some("M"),
        (
            Act::Create,
            CallPc::Register | CallPc::Place | CallPc::Files | CallPc::Verify | CallPc::Repair,
        ) => Some("W1"),
        (Act::Remove, CallPc::Files | CallPc::Deregister) => Some("W1"),
        (_, CallPc::Result) => Some("R"),
        (_, CallPc::Unmark) => Some("U"),
        (Act::Create, CallPc::Keep | CallPc::Deregister)
        | (Act::Remove, CallPc::Register | CallPc::Place | CallPc::Verify | CallPc::Repair) => None,
        (Act::Create | Act::Remove, CallPc::Hold) => None,
    }
}

fn operation(act: Act) -> Operation {
    match act {
        Act::Create => Operation::CreateCheckout,
        Act::Remove => Operation::RemoveCheckout,
    }
}

/// Every step of the create and remove tables some program counter runs.
pub fn steps_run() -> BTreeSet<(Operation, &'static str)> {
    let pcs = [
        CallPc::Hold,
        CallPc::Keep,
        CallPc::Mark,
        CallPc::Register,
        CallPc::Place,
        CallPc::Files,
        CallPc::Verify,
        CallPc::Repair,
        CallPc::Deregister,
        CallPc::Result,
        CallPc::Unmark,
    ];
    let mut set = BTreeSet::new();
    for act in [Act::Create, Act::Remove] {
        for pc in pcs {
            if let Some(name) = table_step(act, pc) {
                tables::step(operation(act), name);
                set.insert((operation(act), name));
            }
        }
    }
    set
}

fn proc(s: &mut S) -> &mut Proc {
    s.proc.as_mut().expect("a live verb")
}

fn done(s: &Slot, act: Act) -> bool {
    s.marker.is_none()
        && match act {
            Act::Create => s.reg && s.file.is_some(),
            Act::Remove => !s.reg && s.file.is_none(),
        }
}

fn keep(kept: &mut BTreeSet<u8>, f: Option<F>) {
    if let Some(F::T(x)) = f {
        kept.insert(x);
    }
}

/// `recover(Resolve)` by the per-path rule: a create's file is written
/// where it stands absent or part written, and a file that is not the
/// record's is kept first and checked out again; a removal keeps what the file holds, then takes the file
/// and the registration.
fn resolve(cfg: &Cfg, s: &mut S, i: usize) {
    if s.slots[i].child.is_some() {
        s.race = true;
    }
    let m = s.slots[i].marker.expect("a marker to finish");
    let slot = &mut s.slots[i];
    match m.act {
        Act::Create => {
            match slot.file {
                None | Some(F::Torn) => slot.file = Some(F::Tgt),
                Some(F::Off) if cfg.mutants.finish_unrepaired => {}
                Some(F::Off) => slot.file = Some(F::Tgt),
                Some(F::Tgt) => {}
                Some(F::T(x)) => {
                    if !cfg.mutants.repair_unkept {
                        s.kept.insert(x);
                    }
                    slot.file = Some(F::Tgt);
                }
            }
            s.slots[i].reg = true;
        }
        Act::Remove => {
            keep(&mut s.kept, slot.file);
            slot.file = None;
            slot.reg = false;
        }
    }
    s.slots[i].marker = None;
}

fn after_slot(cfg: &Cfg, s: &mut S, i: u8) {
    proc(s).pc = if (i as usize) + 1 < SLOTS {
        Pc::Slot(i + 1)
    } else if cfg.plan == Plan::Retire {
        Pc::DeleteWorkweave
    } else {
        Pc::Drop
    };
}

fn late(cfg: &Cfg, act: Act) -> bool {
    cfg.mutants.create_after_drop && act == Act::Create
}

/// A live write over the slot's file: an edit made there after the
/// compare is the guard window's, as with any git write racing an editor.
fn overwrite(s: &mut S, ri: usize) {
    let start = s.slots[ri].marker.and_then(|m| m.start);
    if let Some(F::T(x)) = s.slots[ri].file {
        if !s.kept.contains(&x) && s.slots[ri].file != start {
            s.obl.remove(&x);
            s.window = true;
        }
    }
}

/// A create's write of the files by the per-path rule: a file the compare
/// saw holding an edit is left, and kept; an edit made after the compare is
/// the guard window's.
fn write_files(s: &mut S, ri: usize) {
    let start = s.slots[ri].marker.and_then(|m| m.start);
    match s.slots[ri].file {
        Some(F::T(x)) if s.slots[ri].file == start => {
            s.kept.insert(x);
        }
        _ => {
            overwrite(s, ri);
            s.slots[ri].file = Some(F::Tgt);
        }
    }
}

fn call_step(cfg: &Cfg, s: &mut S, i: u8, act: Act, pc: CallPc) -> String {
    let ri = i as usize;
    if pc != CallPc::Hold && s.slots[ri].child.is_some() {
        s.race = true;
    }
    let leased = cfg.mutants.lease_unkeyed && ri + 1 == SLOTS;
    let key = if s.record.is_some() && !leased {
        Key::Own
    } else {
        Key::Unkeyed
    };
    let next = |s: &mut S, pc: CallPc| proc(s).pc = Pc::Call(i, act, pc);
    match pc {
        CallPc::Hold => {
            if s.slots[ri].child.is_some() && !cfg.mutants.no_group_rule {
                proc(s).failed = true;
                if cfg.plan == Plan::Retire && s.record == Some(Record::Running) {
                    after_slot(cfg, s, i);
                    return format!(
                        "slot {ri}: a live git holds it: Busy; the delete goes on to the next"
                    );
                }
                s.proc = None;
                return format!("slot {ri}: a live git holds it: refused Busy");
            }
            if s.slots[ri].marker.is_some() {
                proc(s).failed = true;
                if cfg.plan == Plan::Retire && s.record == Some(Record::Running) {
                    after_slot(cfg, s, i);
                    return format!("slot {ri}: another call's write refuses Interrupted; the delete goes on to the next");
                }
                s.proc = None;
                return format!("slot {ri}: another call's write refuses Interrupted; the verb ends naming doctor --fix");
            }
            let seen = s.slots[ri].file;
            proc(s).seen = seen;
            next(
                s,
                match act {
                    Act::Create => CallPc::Mark,
                    Act::Remove => CallPc::Keep,
                },
            );
            format!("slot {ri}: hold and compare")
        }
        CallPc::Keep => {
            let f = s.slots[ri].file;
            keep(&mut s.kept, f);
            proc(s).seen = f;
            next(s, CallPc::Mark);
            format!("slot {ri}: what the checkout holds kept first")
        }
        CallPc::Mark => {
            s.slots[ri].touched = true;
            s.slots[ri].marker = Some(Marker {
                act,
                key,
                ours: true,
                start: s.proc.and_then(|p| p.seen),
            });
            next(
                s,
                match act {
                    Act::Create => CallPc::Register,
                    Act::Remove => CallPc::Files,
                },
            );
            format!("slot {ri}: {act:?} marked ({key:?})")
        }
        CallPc::Register => {
            s.slots[ri].reg = true;
            next(
                s,
                match cfg.placement {
                    Placement::Written => CallPc::Files,
                    Placement::Placed | Placement::PlacedMismatch => CallPc::Place,
                },
            );
            format!("slot {ri}: registered")
        }
        CallPc::Place => {
            if s.slots[ri].file.is_none() {
                s.slots[ri].file = Some(F::Torn);
            }
            next(s, CallPc::Files);
            format!("slot {ri}: what other checkouts hold placed, the rest missing")
        }
        CallPc::Verify => {
            let seen = s.slots[ri].file;
            if !cfg.mutants.verify_unkept {
                keep(&mut s.kept, seen);
            }
            proc(s).seen = seen;
            next(s, CallPc::Repair);
            format!("slot {ri}: each placed file compared to the record, what differs kept first")
        }
        CallPc::Repair => {
            let seen = proc(s).seen;
            if matches!(seen, Some(F::Off | F::T(_))) && !cfg.mutants.placed_unverified {
                if s.slots[ri].file != seen {
                    overwrite(s, ri);
                }
                s.slots[ri].file = Some(F::Tgt);
            }
            next(s, CallPc::Result);
            format!("slot {ri}: each placed file that differs checked out again")
        }
        CallPc::Files => match act {
            Act::Create => {
                let placed =
                    s.slots[ri].file == Some(F::Torn) && cfg.placement == Placement::PlacedMismatch;
                write_files(s, ri);
                if placed {
                    s.slots[ri].file = Some(F::Off);
                }
                next(
                    s,
                    match cfg.placement {
                        Placement::Written => CallPc::Result,
                        Placement::Placed | Placement::PlacedMismatch => CallPc::Verify,
                    },
                );
                format!("slot {ri}: missing files written")
            }
            Act::Remove => {
                overwrite(s, ri);
                s.slots[ri].file = None;
                next(s, CallPc::Deregister);
                format!("slot {ri}: files removed")
            }
        },
        CallPc::Deregister => {
            s.slots[ri].reg = false;
            next(s, CallPc::Result);
            format!("slot {ri}: registration dropped")
        }
        CallPc::Result => {
            if key == Key::Own {
                s.slots[ri].rec = true;
            }
            next(s, CallPc::Unmark);
            format!("slot {ri}: result")
        }
        CallPc::Unmark => {
            s.slots[ri].marker = None;
            if late(cfg, act) && s.record.is_none() {
                proc(s).pc = Pc::Late(i + 1);
            } else if s.record == Some(Record::Aborting) {
                proc(s).pc = Pc::Undo(i);
            } else {
                after_slot(cfg, s, i);
            }
            format!("slot {ri}: unmarked")
        }
    }
}

/// The verb takes up the operation's own interrupted writes before it goes
/// on or rolls back.
fn finish_own(cfg: &Cfg, s: &mut S, i: u8) -> String {
    let ri = i as usize;
    let advance = |s: &mut S| {
        proc(s).pc = if ri + 1 < SLOTS {
            Pc::FinishOwn(i + 1)
        } else if s.record == Some(Record::Aborting) {
            Pc::Undo(0)
        } else {
            Pc::Slot(0)
        };
    };
    let aborting = s.record == Some(Record::Aborting);
    let Some(m) = s.slots[ri].marker else {
        advance(s);
        return format!("slot {ri}: nothing interrupted");
    };
    let own = m.key == Key::Own || cfg.mutants.unkeyed_recovered && m.key == Key::Unkeyed;
    if !own || aborting && cfg.mutants.abort_skips_own {
        advance(s);
        return format!("slot {ri}: a write no key of the operation names: left");
    }
    if s.slots[ri].child.is_some() && !cfg.mutants.no_group_rule {
        s.proc = None;
        return format!("slot {ri}: recover refuses Busy while the git a kill left runs");
    }
    if !m.ours {
        s.wrong = Some("the operation finished a write another call began");
    }
    let l = if aborting && m.act == Act::Remove && cfg.mutants.abort_abandons {
        s.slots[ri].marker = None;
        if s.slots[ri].file.is_none() {
            s.slots[ri].reg = true;
            s.slots[ri].file = Some(F::Tgt);
            format!(
                "slot {ri}: abort leaves its own removal as it stood and makes the checkout again"
            )
        } else {
            format!("slot {ri}: abort leaves its own removal as it stood")
        }
    } else {
        resolve(cfg, s, ri);
        format!(
            "slot {ri}: the operation's own interrupted {:?} finished",
            m.act
        )
    };
    advance(s);
    l
}

fn step(cfg: &Cfg, s: &mut S) -> String {
    let p = s.proc.expect("a live verb");
    let label = format!("rwv {:?}", p.verb);
    let what = match p.pc {
        Pc::Start => {
            match p.verb {
                Verb::Run => {
                    s.record = Some(Record::Running);
                    proc(s).pc = Pc::Slot(0);
                    "the operation's record".into()
                }
                Verb::Continue | Verb::Abort if s.record.is_none() => {
                    s.proc = None;
                    "no operation stands".into()
                }
                Verb::Continue => {
                    proc(s).pc = Pc::FinishOwn(0);
                    "continue".into()
                }
                Verb::Abort => {
                    s.record = Some(Record::Aborting);
                    proc(s).pc = Pc::FinishOwn(0);
                    "abort journaled".into()
                }
                Verb::DoctorFix => {
                    for ri in 0..SLOTS {
                        let busy = s.slots[ri].child.is_some() && !cfg.mutants.no_group_rule;
                        let Some(m) = s.slots[ri].marker else {
                            continue;
                        };
                        let keyed = m.key != Key::Unkeyed;
                        if busy || keyed && !cfg.mutants.doctor_finishes_keyed {
                            continue;
                        }
                        if keyed {
                            s.wrong = Some("doctor finished a write an operation's own --continue or abort owns");
                        }
                        resolve(cfg, s, ri);
                    }
                    s.proc = None;
                    "every interrupted write no operation's key names finished; keyed ones reported"
                        .into()
                }
                Verb::OtherOp => {
                    for ri in 0..SLOTS {
                        let busy = s.slots[ri].child.is_some() && !cfg.mutants.no_group_rule;
                        if s.slots[ri].marker.is_some_and(|m| m.key == Key::OtherOp) && !busy {
                            resolve(cfg, s, ri);
                        }
                    }
                    s.proc = None;
                    "the other operation's --continue finishes its own write".into()
                }
            }
        }
        Pc::FinishOwn(i) => finish_own(cfg, s, i),
        Pc::Slot(i) => {
            let ri = i as usize;
            let act = cfg.plan.act(ri);
            if late(cfg, act) || done(&s.slots[ri], act) {
                after_slot(cfg, s, i);
                format!("slot {ri}: nothing to do")
            } else {
                s.slots[ri].journaled = true;
                proc(s).pc = Pc::Call(i, act, CallPc::Hold);
                format!("slot {ri}: {act:?} journaled")
            }
        }
        Pc::Call(i, act, pc) => call_step(cfg, s, i, act, pc),
        Pc::Undo(i) => {
            let ri = i as usize;
            if ri >= SLOTS {
                proc(s).pc = Pc::Drop;
                "every made checkout taken out".into()
            } else if cfg.plan.act(ri) == Act::Create
                && (s.slots[ri].touched || cfg.mutants.undo_by_journal && s.slots[ri].journaled)
                && s.slots[ri].reg
                && s.slots[ri].marker.is_none()
            {
                proc(s).pc = Pc::Call(i, Act::Remove, CallPc::Hold);
                format!("slot {ri}: the checkout the operation made is removed")
            } else if cfg.plan.act(ri) == Act::Remove
                && (s.slots[ri].touched || cfg.mutants.undo_by_journal && s.slots[ri].journaled)
                && !s.slots[ri].pristine()
                && !(cfg.mutants.abort_abandons && s.slots[ri].whole())
                && s.slots[ri].marker.is_none()
                && !cfg.mutants.abort_leaves_removed
            {
                if s.slots[ri].file.is_some() && !cfg.mutants.abort_abandons {
                    proc(s).pc = Pc::Call(i, Act::Remove, CallPc::Hold);
                    format!("slot {ri}: what stands in the checkout the operation removed is kept and taken out")
                } else {
                    proc(s).pc = Pc::Call(i, Act::Create, CallPc::Hold);
                    format!("slot {ri}: the checkout the operation removed is made again")
                }
            } else {
                if s.slots[ri].touched && s.slots[ri].pristine() != cfg.existed(ri) {
                    s.wrong =
                        Some("abort left a checkout the operation touched off its pre-op state");
                }
                proc(s).pc = Pc::Undo(i + 1);
                format!("slot {ri}: put back")
            }
        }
        Pc::DeleteWorkweave => {
            if p.failed && !cfg.mutants.delete_despite_failure {
                s.proc = None;
                "a removal failed: the workweave and its record are kept".into()
            } else {
                for slot in s.slots.iter_mut() {
                    slot.file = None;
                }
                s.workweave = false;
                proc(s).pc = Pc::Drop;
                "the workweave directory removed".into()
            }
        }
        Pc::Drop => {
            for slot in s.slots.iter_mut() {
                slot.journaled = false;
                slot.touched = false;
                if !cfg.mutants.release_skips_writes {
                    slot.rec = false;
                }
            }
            s.record = None;
            if cfg.mutants.create_after_drop && p.verb != Verb::Abort {
                proc(s).pc = Pc::Late(0);
                "the record dropped; alignment's creates follow".into()
            } else {
                s.proc = None;
                "the record dropped; the operation ends".into()
            }
        }
        Pc::Late(i) => {
            let ri = i as usize;
            if ri >= SLOTS {
                s.proc = None;
                "the operation ends".into()
            } else if cfg.plan.act(ri) == Act::Create && !done(&s.slots[ri], Act::Create) {
                proc(s).pc = Pc::Call(i, Act::Create, CallPc::Hold);
                format!("slot {ri}: create, unkeyed")
            } else {
                proc(s).pc = Pc::Late(i + 1);
                format!("slot {ri}: nothing to do")
            }
        }
    };
    format!("{label}: {what}")
}

/// One step of the git a kill of rwv alone left running.
fn child_step(s: &mut S, ri: usize) -> String {
    let (act, pc) = s.slots[ri].child.expect("a live git");
    let slot = &mut s.slots[ri];
    let (next, l) = match (act, pc) {
        (Act::Create, CallPc::Register) => {
            slot.reg = true;
            (Some(CallPc::Files), "registers")
        }
        (Act::Create, _) => {
            write_files(s, ri);
            (None, "writes the files and exits")
        }
        (Act::Remove, CallPc::Files) => {
            overwrite(s, ri);
            s.slots[ri].file = None;
            (Some(CallPc::Deregister), "removes the files")
        }
        (Act::Remove, _) => {
            slot.reg = false;
            (None, "drops the registration and exits")
        }
    };
    s.slots[ri].child = next.map(|n| (act, n));
    format!("git a killed rwv left in slot {ri}: {l}")
}

fn present(s: &S) -> BTreeSet<u8> {
    let mut out = s.kept.clone();
    for slot in &s.slots {
        keep(&mut out, slot.file);
    }
    out
}

fn loss(s: &S) -> bool {
    let pres = present(s);
    s.obl.iter().any(|i| !pres.contains(i))
}

fn stale(s: &S) -> bool {
    s.proc.is_none()
        && s.record.is_none()
        && s.slots.iter().any(|x| x.marker.is_some_and(|m| m.ours))
}

fn goal(s: &S) -> bool {
    s.proc.is_none()
        && s.record.is_none()
        && s.slots
            .iter()
            .all(|x| x.marker.is_none() && x.child.is_none())
}

fn start(s: &S, verb: Verb) -> S {
    let mut t = s.clone();
    t.proc = Some(Proc {
        verb,
        pc: Pc::Start,
        failed: false,
        seen: None,
    });
    t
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

pub struct LinkedModel {
    cfg: Cfg,
    cache: crate::explore::RecoveryCache,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Policy {
    Continue,
    Abort,
}

impl LinkedModel {
    pub fn new(cfg: Cfg) -> Self {
        Self {
            cfg,
            cache: crate::explore::RecoveryCache::default(),
        }
    }

    /// The operator follows the advice: `rwv doctor --fix` where a write no
    /// key of the operation names stands in its way or the operation is
    /// gone, otherwise `--continue` (or, with `Abort`, `rwv abort`).
    fn drive(&self, from: &S, policy: Policy) -> Result<usize, (Vec<String>, String)> {
        let mut s = from.clone();
        let mut trace = Vec::new();
        let mut seen = BTreeSet::new();
        let mut path = Vec::new();
        let salt = policy == Policy::Abort;
        for n in 0..200 {
            if goal(&s) {
                return Ok(self.remember(&path, n));
            }
            let key = crate::explore::fingerprint(&(&s, salt));
            if let Some(rest) = self.cache.get(key) {
                return Ok(self.remember(&path, n + rest));
            }
            path.push(key);
            if !seen.insert(s.clone()) {
                return Err((trace, "cycle: the advised recovery revisits a state".into()));
            }
            let (t, l) = if s.proc.is_some() {
                let mut t = s.clone();
                let l = step(&self.cfg, &mut t);
                (t, l)
            } else if let Some(ri) = s.slots.iter().position(|x| x.child.is_some()) {
                let mut t = s.clone();
                let l = child_step(&mut t, ri);
                (t, l)
            } else {
                let has = |k: Key| s.slots.iter().any(|x| x.marker.is_some_and(|m| m.key == k));
                let verb = if has(Key::OtherOp) {
                    Verb::OtherOp
                } else if s.record.is_none() || has(Key::Unkeyed) {
                    Verb::DoctorFix
                } else if policy == Policy::Abort {
                    Verb::Abort
                } else {
                    Verb::Continue
                };
                (start(&s, verb), format!("operator runs {verb:?} (advised)"))
            };
            trace.push(l);
            if loss(&t) {
                return Err((trace, "LOSS during recovery".into()));
            }
            if let Some(w) = t.wrong {
                return Err((trace, format!("during recovery: {w}")));
            }
            s = t;
        }
        Err((trace, "no convergence in 200 steps".into()))
    }

    fn remember(&self, path: &[u64], total: usize) -> usize {
        for (i, key) in path.iter().enumerate() {
            self.cache.put(*key, total - i);
        }
        total
    }
}

impl Model for LinkedModel {
    type State = S;

    fn initial(&self) -> Vec<(S, String)> {
        let cfg = &self.cfg;
        let mut slots = [Slot {
            reg: false,
            file: None,
            marker: None,
            journaled: false,
            touched: false,
            rec: false,
            child: None,
        }; SLOTS];
        for (i, slot) in slots.iter_mut().enumerate() {
            if cfg.plan.act(i) == Act::Remove {
                slot.reg = true;
                slot.file = Some(F::Tgt);
            }
        }
        let other = match cfg.left {
            Left::Nothing => None,
            Left::OtherOp => Some(Key::OtherOp),
            Left::Unkeyed => Some(Key::Unkeyed),
        };
        if let Some(key) = other {
            let last = &mut slots[SLOTS - 1];
            last.reg = true;
            last.file = Some(F::Torn);
            last.marker = Some(Marker {
                act: Act::Create,
                key,
                ours: false,
                start: None,
            });
        }
        let s = S {
            slots,
            record: None,
            workweave: true,
            proc: None,
            kept: BTreeSet::new(),
            obl: BTreeSet::new(),
            next_id: 0,
            edits_left: cfg.edits,
            kills: 0,
            wrong: None,
            window: false,
            race: false,
        };
        vec![(
            start(&s, Verb::Run),
            format!("{:?}, {:?} left", cfg.plan, cfg.left),
        )]
    }

    fn successors(&self, s: &S) -> Vec<(S, String)> {
        let cfg = &self.cfg;
        let mut from = s.clone();
        from.window = false;
        from.race = false;
        let s = &from;
        let mut out = Vec::new();
        match s.proc {
            Some(p) => {
                let mut t = s.clone();
                let l = step(cfg, &mut t);
                out.push((t, l));
                let mut k = s.clone();
                k.proc = None;
                k.kills += 1;
                out.push((k, "KILL rwv".into()));
                if let Pc::Call(
                    i,
                    act,
                    pc @ (CallPc::Register | CallPc::Files | CallPc::Deregister),
                ) = p.pc
                {
                    let ri = i as usize;
                    let start = s.slots[ri].marker.and_then(|m| m.start);
                    let left = act == Act::Create
                        && matches!(s.slots[ri].file, Some(F::T(_)))
                        && s.slots[ri].file == start;
                    if pc == CallPc::Files && !left {
                        let mut d = s.clone();
                        d.proc = None;
                        d.kills += 1;
                        overwrite(&mut d, ri);
                        d.slots[ri].file = Some(F::Torn);
                        out.push((
                            d,
                            format!("KILL inside the {act:?}'s file write (part written)"),
                        ));
                    }
                    if s.slots[ri].child.is_none() {
                        let mut a = s.clone();
                        a.proc = None;
                        a.kills += 1;
                        a.slots[ri].child = Some((act, pc));
                        out.push((a, "KILL rwv alone; its git runs on".into()));
                    }
                }
            }
            None => {
                for ri in 0..SLOTS {
                    if s.slots[ri].child.is_some() {
                        let mut t = s.clone();
                        let l = child_step(&mut t, ri);
                        out.push((t, l));
                    }
                }
                if s.record.is_some() {
                    out.push((start(s, Verb::Continue), "operator runs --continue".into()));
                    out.push((start(s, Verb::Abort), "operator runs rwv abort".into()));
                }
                if s.slots.iter().any(|x| x.marker.is_some()) {
                    out.push((
                        start(s, Verb::DoctorFix),
                        "operator runs rwv doctor --fix".into(),
                    ));
                }
                if s.slots
                    .iter()
                    .any(|x| x.marker.is_some_and(|m| m.key == Key::OtherOp))
                {
                    out.push((
                        start(s, Verb::OtherOp),
                        "operator continues the other operation".into(),
                    ));
                }
            }
        }
        if s.edits_left > 0 && (s.proc.is_none() || cfg.concurrent) {
            for ri in 0..SLOTS {
                if s.slots[ri].file.is_some() {
                    let mut t = s.clone();
                    t.slots[ri].file = Some(F::T(t.next_id));
                    t.obl.insert(t.next_id);
                    t.next_id += 1;
                    t.edits_left -= 1;
                    release_own(s, &mut t);
                    out.push((
                        t,
                        format!("operator edits slot {ri}'s file as T{}", s.next_id),
                    ));
                }
            }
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
        if let Some(w) = t.wrong {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: w.into(),
                recovery: None,
            });
        }
        if t.race {
            v.push(Violation {
                kind: "RACE",
                key: "a write beside the git a killed rwv left running".into(),
                recovery: None,
            });
        }
        if t.window {
            v.push(Violation {
                kind: "PARITY-GUARD-WINDOW",
                key: "a live removal deletes a file changed after its keep-first read".into(),
                recovery: None,
            });
        }
        if t.slots
            .iter()
            .any(|x| x.marker.is_none() && x.file == Some(F::Off))
        {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "a create ended holding a placed file that is not the record's".into(),
                recovery: None,
            });
        }
        if t.proc.is_none() && t.record.is_none() && t.slots.iter().any(|x| x.rec) {
            v.push(Violation {
                kind: "STALE-RECORD",
                key: "a record keyed to the operation outlives it".into(),
                recovery: None,
            });
        }
        if stale(t) {
            v.push(Violation {
                kind: "STALE-MARKER",
                key: "the operation's own marker stands with its record gone".into(),
                recovery: None,
            });
        }
        v
    }

    fn terminal(&self, kind: &str) -> bool {
        !matches!(kind, "RECOVERY-FAILS" | "PARITY-GUARD-WINDOW")
    }

    fn counts_against(&self, kind: &str) -> bool {
        kind != "PARITY-GUARD-WINDOW"
    }

    fn recovery(&self, t: &S) -> Option<Result<usize, Violation>> {
        if t.proc.is_some() || loss(t) || t.wrong.is_some() || stale(t) {
            return None;
        }
        let mut longest = 0;
        for policy in [Policy::Continue, Policy::Abort] {
            match self.drive(t, policy) {
                Ok(n) => longest = longest.max(n),
                Err((tr, why)) => {
                    return Some(Err(Violation {
                        kind: "RECOVERY-FAILS",
                        key: format!("{policy:?}: {why}"),
                        recovery: Some(tr),
                    }))
                }
            }
        }
        Some(Ok(longest))
    }

    fn pruned(&self, t: &S) -> bool {
        t.kills > self.cfg.kills
    }

    fn show(&self, s: &S) -> String {
        let slots: Vec<String> = s
            .slots
            .iter()
            .map(|x| {
                format!(
                    "{{{}{:?} marker {:?}{}{}}}",
                    if x.reg { "reg " } else { "" },
                    x.file,
                    x.marker.map(|m| (m.act, m.key)),
                    if x.journaled { " journaled" } else { "" },
                    x.child
                        .map_or(String::new(), |c| format!(" git-left-running {c:?}"))
                )
            })
            .collect();
        format!(
            "record {:?} slots {} workweave {} kept {:?} obl {:?}",
            s.record,
            slots.join(" "),
            s.workweave,
            s.kept,
            s.obl
        )
    }

    fn canonical(&self, s: &mut S) {
        let mut r = Renaming::default();
        for slot in s.slots.iter_mut() {
            if let Some(F::T(x)) = slot.file.as_mut() {
                r.name(x);
            }
            if let Some(Some(F::T(x))) = slot.marker.as_mut().map(|m| m.start.as_mut()) {
                r.name(x);
            }
        }
        if let Some(Some(F::T(x))) = s.proc.as_mut().map(|p| p.seen.as_mut()) {
            r.name(x);
        }
        let obl = s.obl.clone();
        s.kept.retain(|t| obl.contains(t));
        r.set(&mut s.obl);
        r.set(&mut s.kept);
        s.next_id = r.next();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_explored_steps_are_exactly_the_create_and_remove_tables() {
        let run = steps_run();
        for o in [Operation::CreateCheckout, Operation::RemoveCheckout] {
            for st in tables::steps(o) {
                assert!(run.contains(&(o, st.name)), "{o:?} {}", st.name);
            }
        }
        assert_eq!(
            run.len(),
            tables::steps(Operation::CreateCheckout).len()
                + tables::steps(Operation::RemoveCheckout).len()
        );
    }
}
