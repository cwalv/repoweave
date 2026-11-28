//! `integrate` (`Replay`, `Merge`, `Copy`), `resume` and abort's `restore`,
//! inside one core operation over one or two repos: the journal, the
//! starting states, each repo's bracketed checkout calls, the relock, and the
//! operator's `--continue`, `--take-as-finished`, `--abandon-interrupted`
//! and `rwv abort`, with rwv killed between any two steps and the VCS
//! process killed between or inside its own steps.
//!
//! Each repo's branch stands at S. A replay builds its picks on a detached
//! HEAD from `onto` and moves the branch when it finishes; a merge and a
//! copy commit on the branch itself. A pick either applies clean or stops
//! with conflicts the operator resolves by typing a version, which is what
//! the loss check follows into commits, restore points and records. A replay's
//! `--exec` line appends the pair (pick, HEAD) after each pick; the record
//! folds those pairs into a rewrite map, `complete` only where every commit
//! of the result is accounted for. A head-first merge may find its `with`
//! already held: nothing runs, and the tip it started from is the result.

use std::collections::BTreeSet;

use crate::explore::{fingerprint, Budget, Model, RecoveryCache, Renaming, Violation};
use crate::tables::{self, Operation};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Op {
    Replay,
    Merge,
    Copy,
}

impl Op {
    pub fn parse(s: &str) -> Option<Op> {
        Some(match s {
            "replay" => Op::Replay,
            "merge" => Op::Merge,
            "copy" => Op::Copy,
            _ => return None,
        })
    }

    pub fn operation(self) -> Operation {
        match self {
            Op::Replay => Operation::Replay,
            Op::Merge => Operation::Merge,
            Op::Copy => Operation::Copy,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// `recover` continues a VCS operation cut short inside a step.
    pub recover_continues: bool,
    /// The verb whose `recover` found a cut-short stop continues it in the
    /// same run instead of ending and naming what to check.
    pub continue_past_cut_short: bool,
    /// A VCS process killed while rwv lives is read by its exit as a stop,
    /// not by the state it leaves: a kill between picks, with no conflict
    /// and no stop state, is recorded as an ordinary stop.
    pub kill_read_as_stop: bool,
    /// Only an unmerged index reads as a stop: a stop git marks otherwise
    /// (a recorded resolution replayed with nothing unmerged, a resolution
    /// staged, the operator's `break` or `edit` line last in the done list)
    /// reads as cut short.
    pub mark_read_as_cut_short: bool,
    pub no_group_rule: bool,
    /// Abort's restore line moves the branch back without keeping the tip
    /// it leaves.
    pub restore_drops_tip: bool,
    /// Abort's cancel line cancels the VCS operation with no keep-first
    /// restore point.
    pub cancel_unkept: bool,
    /// The fold reads a pick with no recorded pair as dropped.
    pub fold_missing_as_dropped: bool,
    /// The fold reads a commit the result holds that no pick made as added,
    /// and the record as complete.
    pub fold_added_as_complete: bool,
    /// Core relocks a result whose record is not complete, without
    /// `--take-as-finished`.
    pub relock_incomplete: bool,
    /// Abort plans a branch at a tip neither the starting state nor the
    /// operation's records name as one to move back.
    pub abort_moves_foreign: bool,
    /// Core starts the operation with the last repo's starting state unfiled.
    pub savepoint_unfiled: bool,
    /// Alignment runs after the record is dropped, its brings unkeyed.
    pub align_after_drop: bool,
    /// The relock writes and commits the lock though the project's tip
    /// already holds it.
    pub relock_no_skip: bool,
    /// The relock writes and commits the lock before journaling its intent.
    pub relock_write_first: bool,
    /// The continue's re-map moves the project branch back to the replay's
    /// recorded tip whenever its head is not a commit the replay wrote.
    pub remap_unless_written: bool,
    /// A merge's or copy's continue reads the VCS's stop state left after
    /// its last commit as a pick still to conclude, and commits it again.
    pub quit_recommits: bool,
    /// Abort drops the starting state only of a repo one of its lines restored.
    pub drop_per_line: bool,
    /// The operation's own interrupted brings are not taken up when it is
    /// resumed, and a step finds its checkout in place before its marker.
    pub in_place_first: bool,
    /// The recover of the re-map's rewrite, a bring keyed to the
    /// integration, writes the bring's own outcome over the integration's
    /// record under that key.
    pub recover_writes_brought: bool,
    /// The recover of the rewrite moves the branch to the rewrite though
    /// the operator committed on the recorded tip since the kill.
    pub rewrite_over_commits: bool,
    /// The continue takes a repo whose stop a foreign tool ended as
    /// concluded, without checking it stands on what the operation wrote.
    pub foreign_unchecked: bool,
    /// A carry's integrate issued again by a continue replays from the
    /// lineage base instead of the base its plan journaled.
    pub carry_base_unjournaled: bool,
    /// The release drops the integrations' records and leaves the records
    /// of the operation's own brings of each checkout.
    pub release_skips_brings: bool,
    /// A head-first merge of a `with` the tip already holds records the
    /// tip it started from as a commit it wrote, and its rewrites as not
    /// complete.
    pub held_claims_start: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub op: Op,
    pub repos: u8,
    pub picks: u8,
    /// The picks that conflict, as a bit mask applied to every repo; `None`
    /// explores every mask for every repo.
    pub conflicts: Option<u8>,
    pub kills: u8,
    /// The operator's own VCS commands while a stop stands: finishing,
    /// cancelling or skipping by hand, editing the replay's plan, deleting
    /// its record file.
    pub hand: u8,
    /// The operator moves a branch to a tip of their own.
    pub moves: u8,
    /// The operator retypes a resolution while rwv runs.
    pub concurrent: bool,
    /// A replay that carries the member's own commits from a base above a
    /// commit it took in that the receiving tip dropped.
    pub carry: bool,
    /// A head-first merge of a `with` the tip already holds: the VCS has
    /// nothing to merge and the tip it started from is the result.
    pub held: bool,
    /// A recorded resolution resolves every conflicting pick of a merge or a
    /// copy: git stops with the resolution staged and nothing unmerged.
    pub rerere: bool,
    /// The replay's plan holds an operator's `break` (or `edit`) line after
    /// each pick this mask names: git stops there with nothing unmerged.
    pub breaks: u8,
    pub mutants: Mutants,
}

impl Cfg {
    fn n(&self) -> u8 {
        match self.op {
            Op::Merge => u8::from(!self.held),
            Op::Replay | Op::Copy => self.picks.clamp(1, 2),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Res {
    Clean,
    Typed(u8),
    Debris,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Pick {
    Img(u8, Res),
    Foreign,
    /// A commit the member took in that the receiving tip no longer holds:
    /// below a carry's base.
    Taken,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Tip {
    onto: bool,
    picks: Vec<Pick>,
}

impl Tip {
    fn start() -> Tip {
        Tip {
            onto: false,
            picks: Vec::new(),
        }
    }

    fn ids(&self, out: &mut BTreeSet<u8>) {
        for p in &self.picks {
            if let Pick::Img(_, Res::Typed(t)) = p {
                out.insert(*t);
            }
        }
    }
}

/// Where the VCS operation stands: the pick it is at and the phase of it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Ph {
    Apply,
    Commit,
    /// The replay's `--exec` line is next in the plan.
    Exec,
    /// The `--exec` line is in git's done list and its append has not run:
    /// a continue does not run it again.
    ExecRun,
    /// A merge's or copy's last pick is committed and the VCS's stop state
    /// (`MERGE_HEAD`, `CHERRY_PICK_HEAD`) still stands until its quit.
    Quit,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Git {
    k: u8,
    ph: Ph,
    plan_edited: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Work {
    Clean,
    Applied,
    Markers,
    Resolved(u8),
    Debris,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Line {
    Cancel,
    MoveBack,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum CallOp {
    Integrate,
    Resume,
    Restore(Line),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Marker {
    call: CallOp,
    recovering: bool,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Rec {
    None,
    Stop { cut: bool },
    Done { tip: Tip, complete: bool },
    Cancelled,
    Restored,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Repo {
    mask: u8,
    branch: Tip,
    head: Option<Tip>,
    git: Option<Git>,
    work: Work,
    pairs: Vec<(u8, u8)>,
    marker: Option<Marker>,
    child: bool,
    lock: bool,
    rec: Rec,
    savepoint: bool,
    intent: bool,
    accepted: bool,
    /// A verb has ended naming this repo's cut-short stop and what to
    /// check before continuing it.
    told_cut: bool,
    /// The VCS process was killed while rwv waited on it: it exited
    /// non-zero, by a code where the platform gives no signal.
    exited_by_kill: bool,
    /// git stopped at an operator's `break` or `edit` line in the replay's plan.
    at_break: bool,
    /// Where the checkout alignment brings to the lock stands.
    aligned: Tip,
    /// Files of that checkout part written by a bring a kill cut short.
    aligned_torn: bool,
    align_marker: Option<AlignMarker>,
    /// The record a bring of this checkout under the operation's key left.
    align_rec: bool,
}

/// The marker of alignment's bring of one checkout: the tip it brings to,
/// and whether it carries the operation's key.
#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct AlignMarker {
    to: Tip,
    keyed: bool,
}

impl Repo {
    fn conflicted(&self) -> bool {
        self.git.is_some() && matches!(self.work, Work::Markers | Work::Resolved(_))
    }

    /// The state git leaves marks a stop: an unmerged index, a resolution
    /// staged at a stop (`MERGE_MSG` listing its conflicts, a replay's
    /// stopped-sha), or a `break` or `edit` the last line of the done list.
    fn stop_marked(&self, cfg: &Cfg) -> bool {
        if cfg.mutants.mark_read_as_cut_short {
            self.git.is_some() && self.work == Work::Markers
        } else {
            self.conflicted() || self.git.is_some() && self.at_break
        }
    }

    fn at_start(&self) -> bool {
        self.git.is_none() && self.head.is_none() && self.branch == Tip::start()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Phase {
    Running,
    Relocked,
    Aborting,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Verb {
    Sync,
    Continue,
    TakeAsFinished,
    Abort,
}

/// The project checkout's `rwv.lock`, as the relock leaves it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum ProjLock {
    /// As the starting state holds it.
    Clean,
    /// Core's own write of the new lock, uncommitted.
    Written,
    /// Committed on the project's branch, under the operation's key where
    /// the relock's intent was journaled first.
    Committed { keyed: bool },
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum CorePc {
    Start,
    File(u8),
    Classify,
    Intent,
    Relock,
    RelockJournal,
    RelockWrite,
    RelockCommit,
    RelockDone,
    /// The re-map's rewrite bring: marked, moved, recorded, unmarked.
    Rewrite(u8),
    /// The operation taken up again: its own interrupted brings finished
    /// before its first step.
    Sweep {
        remap: bool,
    },
    Remap,
    Align(u8, AlignPc),
    Release,
    Drop,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum ProjRewrite {
    /// At the replay's recorded tip.
    Recorded,
    /// The bring's marker stands; the branch is not moved yet.
    Marked,
    /// The branch is at the rewrite; the bring's marker stands.
    Moved,
    /// At the rewrite, the bring unmarked.
    Rewritten,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum ProjRecord {
    /// The integration's outcome, naming the recorded tip or its rewrite.
    Integrated { rewritten: bool },
    /// A bring's outcome, written over the integration's.
    Brought,
}

/// Alignment's bring of one repo's checkout to the lock: the hold and
/// compare, the marker, the write, the unmark.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum AlignPc {
    Hold,
    Mark,
    Write,
    Unmark,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum CallPc {
    Hold,
    Keep,
    Mark,
    Run,
    Ran,
    VcsAbort,
    W1,
    W2,
    RecoverMarked,
    Recover,
    Result,
    Unmark,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum How {
    Run,
    Resolve,
    Abandon,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Call {
    op: CallOp,
    how: How,
    pc: CallPc,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Ret {
    Done,
    Stopped,
    CutShort,
    NothingWritten,
    Moved,
    Busy,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Advice {
    Resolve,
    CheckCutShort,
    AbandonInterrupted,
    TakeAsFinishedOrAbort,
    Abort,
    ClearMark,
    Retry,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Proc {
    verb: Verb,
    abandon: bool,
    r: u8,
    pc: CorePc,
    call: Option<Call>,
    ret: Option<Ret>,
    skipped: Option<Advice>,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    repos: Vec<Repo>,
    core: Option<Phase>,
    lock: Vec<Tip>,
    kept: BTreeSet<u8>,
    proc: Option<Proc>,
    advice: Option<Advice>,
    obl: BTreeSet<u8>,
    next_id: u8,
    hand_left: u8,
    moves_left: u8,
    kills: u8,
    proj: ProjLock,
    /// Commits the operator made on the project's branch, on top of what
    /// the operation wrote there, each holding a typed version.
    proj_typed: Vec<u8>,
    /// The re-map's bring of the project's branch to a rewrite of the
    /// replay's recorded tip, under the integration's key.
    proj_rewrite: ProjRewrite,
    /// What the integration's key records for the project.
    proj_record: ProjRecord,
    relock_intent: bool,
    relock_commits: u8,
    wrong: Option<&'static str>,
    untruthful: Option<&'static str>,
}

/// The table step each call's program counter runs.
pub fn table_step(call: CallOp, pc: CallPc) -> Option<&'static str> {
    match (call, pc) {
        (CallOp::Restore(_), CallPc::Keep) => Some("K"),
        (_, CallPc::Mark) => Some("M"),
        (CallOp::Integrate, CallPc::Run | CallPc::Ran) => Some("I1"),
        (CallOp::Resume, CallPc::Run | CallPc::Ran | CallPc::VcsAbort) => Some("R1"),
        (CallOp::Restore(_), CallPc::W1 | CallPc::VcsAbort) => Some("W1"),
        (CallOp::Restore(_), CallPc::W2) => Some("W2"),
        (_, CallPc::Result) => Some("R"),
        (_, CallPc::Unmark) => Some("U"),
        (
            CallOp::Integrate | CallOp::Resume | CallOp::Restore(_),
            CallPc::Hold
            | CallPc::Keep
            | CallPc::Run
            | CallPc::Ran
            | CallPc::VcsAbort
            | CallPc::W1
            | CallPc::W2
            | CallPc::RecoverMarked
            | CallPc::Recover,
        ) => None,
    }
}

fn call_operation(op: Op, call: CallOp) -> Operation {
    match call {
        CallOp::Integrate => op.operation(),
        CallOp::Resume => Operation::Resume,
        CallOp::Restore(_) => Operation::Restore,
    }
}

/// Every step of the integrate, resume and restore tables some program
/// counter of this explorer runs.
pub fn steps_run(op: Op) -> BTreeSet<(Operation, &'static str)> {
    let pcs = [
        CallPc::Hold,
        CallPc::Keep,
        CallPc::Mark,
        CallPc::Run,
        CallPc::Ran,
        CallPc::VcsAbort,
        CallPc::W1,
        CallPc::W2,
        CallPc::RecoverMarked,
        CallPc::Recover,
        CallPc::Result,
        CallPc::Unmark,
    ];
    let calls = [
        CallOp::Integrate,
        CallOp::Resume,
        CallOp::Restore(Line::Cancel),
        CallOp::Restore(Line::MoveBack),
    ];
    let mut set = BTreeSet::new();
    for c in calls {
        for pc in pcs {
            if let Some(name) = table_step(c, pc) {
                let o = call_operation(op, c);
                tables::step(o, name);
                set.insert((o, name));
            }
        }
    }
    set
}

fn rwv_result(cfg: &Cfg, t: &Tip) -> bool {
    t.onto == (cfg.op == Op::Replay)
        && !t.picks.is_empty()
        && t.picks.iter().all(|p| matches!(p, Pick::Img(..)))
}

/// What the record's fold makes of a finished operation's branch: whether
/// it accounts for every commit, and whether what it says is true.
fn fold(cfg: &Cfg, r: &Repo) -> (bool, bool) {
    if cfg.mutants.fold_added_as_complete && r.branch.picks.contains(&Pick::Foreign) {
        let mut made = r.clone();
        made.branch.picks.retain(|p| *p != Pick::Foreign);
        let honest = Cfg {
            mutants: Mutants {
                fold_added_as_complete: false,
                ..cfg.mutants
            },
            ..*cfg
        };
        let (complete, _) = fold(&honest, &made);
        return (complete, !complete);
    }
    let tip = &r.branch;
    let n = cfg.n();
    if tip.picks.contains(&Pick::Foreign) || tip.onto != (cfg.op == Op::Replay) {
        return (false, true);
    }
    match cfg.op {
        Op::Merge if cfg.held && cfg.mutants.held_claims_start => (false, true),
        Op::Merge | Op::Copy => {
            let expect: Vec<u8> = (0..n).collect();
            let got: Vec<u8> = tip
                .picks
                .iter()
                .filter_map(|p| match p {
                    Pick::Img(k, _) => Some(*k),
                    Pick::Foreign | Pick::Taken => None,
                })
                .collect();
            (got == expect, true)
        }
        Op::Replay => {
            let mut claimed: BTreeSet<usize> = BTreeSet::new();
            let mut said: Vec<Option<usize>> = Vec::new();
            for k in 0..n {
                let pair = r.pairs.iter().rev().find(|(pk, _)| *pk == k);
                match pair {
                    None if cfg.mutants.fold_missing_as_dropped => said.push(None),
                    None => return (false, true),
                    Some((_, len)) => {
                        let pos = *len as usize;
                        let image = pos
                            .checked_sub(1)
                            .and_then(|i| tip.picks.get(i).map(|p| (i, *p)));
                        match image {
                            None => said.push(None),
                            Some((i, _)) if claimed.contains(&i) => said.push(None),
                            Some((i, Pick::Img(..))) => {
                                claimed.insert(i);
                                said.push(Some(i));
                            }
                            Some((_, Pick::Foreign | Pick::Taken)) => return (false, true),
                        }
                    }
                }
            }
            if claimed.len() != tip.picks.len() {
                return (false, true);
            }
            let truth: Vec<Option<usize>> = (0..n)
                .map(|k| {
                    tip.picks
                        .iter()
                        .position(|p| matches!(p, Pick::Img(j, _) if *j == k))
                })
                .collect();
            (true, truth == said)
        }
    }
}

fn next_ph(cfg: &Cfg, k: u8) -> Option<Git> {
    if k + 1 < cfg.n() {
        Some(Git {
            k: k + 1,
            ph: Ph::Apply,
            plan_edited: false,
        })
    } else {
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Runner {
    Rwv,
    Recover,
    Hand,
}

/// One step of the VCS process; `false` once it has exited.
fn git_step(cfg: &Cfg, s: &mut S, ri: usize, runner: Runner) -> (bool, String) {
    let r = &mut s.repos[ri];
    r.at_break = false;
    let g = r.git.expect("a VCS operation in progress");
    match g.ph {
        Ph::Apply => {
            if r.lock {
                return (false, "git: index.lock exists; exits".into());
            }
            if r.mask & (1 << g.k) != 0 && cfg.rerere && cfg.op != Op::Replay {
                let id = s.next_id;
                s.next_id += 1;
                s.obl.insert(id);
                let r = &mut s.repos[ri];
                r.work = Work::Resolved(id);
                r.git = Some(Git {
                    ph: Ph::Commit,
                    ..g
                });
                (
                    false,
                    format!(
                        "git: pick {} conflicts; a recorded resolution resolves it as T{id}; stops, nothing unmerged",
                        g.k
                    ),
                )
            } else if r.mask & (1 << g.k) != 0 {
                r.work = Work::Markers;
                r.git = Some(Git {
                    ph: Ph::Commit,
                    ..g
                });
                (false, format!("git: pick {} conflicts; stops", g.k))
            } else {
                r.work = Work::Applied;
                r.git = Some(Git {
                    ph: Ph::Commit,
                    ..g
                });
                (true, format!("git: pick {} applied", g.k))
            }
        }
        Ph::Commit => {
            if r.lock {
                return (false, "git: index.lock exists; exits".into());
            }
            let res = match r.work {
                Work::Applied => Res::Clean,
                Work::Resolved(t) => Res::Typed(t),
                Work::Debris => Res::Debris,
                Work::Markers => return (false, "git: unresolved; stays stopped".into()),
                Work::Clean => Res::Clean,
            };
            if res == Res::Debris && runner != Runner::Hand && !r.told_cut {
                s.wrong = Some("rwv committed a VCS step's partial write");
            }
            let r = &mut s.repos[ri];
            let pick = Pick::Img(g.k, res);
            match cfg.op {
                Op::Replay => r.head.get_or_insert_with(|| Tip {
                    onto: true,
                    picks: Vec::new(),
                }),
                Op::Merge | Op::Copy => &mut r.branch,
            }
            .picks
            .push(pick);
            r.work = Work::Clean;
            r.git = match cfg.op {
                Op::Replay => Some(Git { ph: Ph::Exec, ..g }),
                Op::Merge | Op::Copy => next_ph(cfg, g.k).or(Some(Git { ph: Ph::Quit, ..g })),
            };
            if cfg.op == Op::Replay && cfg.breaks & (1 << g.k) != 0 {
                r.at_break = true;
                return (
                    false,
                    format!(
                        "git: pick {} committed; the plan's break: stops, nothing unmerged",
                        g.k
                    ),
                );
            }
            (true, format!("git: pick {} committed", g.k))
        }
        Ph::Quit => {
            r.git = None;
            (
                false,
                format!("git: pick {} concluded; its stop state quit", g.k),
            )
        }
        Ph::Exec => {
            r.git = Some(Git {
                ph: Ph::ExecRun,
                ..g
            });
            (true, format!("git: exec {} moved to done", g.k))
        }
        Ph::ExecRun => {
            let len = r.head.as_ref().map_or(0, |h| h.picks.len()) as u8;
            r.pairs.push((g.k, len));
            match next_ph(cfg, g.k) {
                Some(n) => {
                    r.git = Some(Git {
                        plan_edited: g.plan_edited,
                        ..n
                    });
                    (true, format!("git: exec {} appended its pair", g.k))
                }
                None => {
                    let mut head = r.head.take().unwrap_or(Tip {
                        onto: true,
                        picks: Vec::new(),
                    });
                    if g.plan_edited {
                        head.picks.push(Pick::Foreign);
                    }
                    r.branch = head;
                    r.git = None;
                    (
                        false,
                        format!("git: exec {} appended; replay done, branch moved", g.k),
                    )
                }
            }
        }
    }
}

/// Where a continue of a stopped operation starts: an `--exec` line
/// already in git's done list is not run again.
fn continue_from(cfg: &Cfg, r: &mut Repo) {
    if let Some(g) = r.git {
        if g.ph == Ph::Quit && cfg.mutants.quit_recommits {
            r.git = Some(Git {
                ph: Ph::Commit,
                ..g
            });
        }
        if g.ph == Ph::ExecRun {
            match next_ph(cfg, g.k) {
                Some(n) => {
                    r.git = Some(Git {
                        plan_edited: g.plan_edited,
                        ..n
                    })
                }
                None => {
                    let mut head = r.head.take().unwrap_or(Tip {
                        onto: true,
                        picks: Vec::new(),
                    });
                    if g.plan_edited {
                        head.picks.push(Pick::Foreign);
                    }
                    r.branch = head;
                    r.git = None;
                }
            }
        }
    }
}

fn run_to_exit(cfg: &Cfg, s: &mut S, ri: usize, runner: Runner) {
    continue_from(cfg, &mut s.repos[ri]);
    while s.repos[ri].git.is_some() {
        let (more, _) = git_step(cfg, s, ri, runner);
        if !more {
            break;
        }
    }
}

/// The VCS's own cancel: back to where the operation began, dropping its
/// commits and the resolution standing.
fn vcs_abort(r: &mut Repo) {
    r.at_break = false;
    r.git = None;
    r.head = None;
    r.branch = Tip::start();
    r.work = Work::Clean;
}

fn ret_of(cfg: &Cfg, r: &Repo) -> Ret {
    if r.git.is_none() {
        Ret::Done
    } else if r.stop_marked(cfg) || cfg.mutants.kill_read_as_stop && r.exited_by_kill {
        Ret::Stopped
    } else {
        Ret::CutShort
    }
}

fn proc(s: &mut S) -> &mut Proc {
    s.proc.as_mut().expect("a live call")
}

fn call(s: &mut S) -> &mut Call {
    proc(s).call.as_mut().expect("a checkout call")
}

fn ret(s: &mut S, v: Ret) {
    let p = proc(s);
    p.call = None;
    p.ret = Some(v);
}

fn end(s: &mut S, advice: Option<Advice>) {
    s.proc = None;
    s.advice = advice;
}

fn record_result(cfg: &Cfg, s: &mut S, ri: usize) {
    let (complete, truthful) = fold(cfg, &s.repos[ri]);
    let r = &mut s.repos[ri];
    if cfg.held && r.at_start() {
        r.rec = Rec::Done {
            tip: Tip::start(),
            complete: !cfg.mutants.held_claims_start,
        };
        if cfg.mutants.held_claims_start {
            s.untruthful = Some(
                "the record claims the tip a merge with nothing to take started from as written",
            );
        }
        return;
    }
    r.rec = match ret_of(cfg, r) {
        Ret::Done if r.at_start() => Rec::Cancelled,
        Ret::Done => Rec::Done {
            tip: r.branch.clone(),
            complete,
        },
        Ret::Stopped => Rec::Stop { cut: false },
        _ => Rec::Stop { cut: true },
    };
    if complete && !truthful {
        s.untruthful = Some("the record says complete and maps a pick wrongly");
    }
}

fn call_step(cfg: &Cfg, s: &mut S) -> String {
    let p = s.proc.expect("a live call");
    let c = p.call.expect("a checkout call");
    let ri = p.r as usize;
    match c.pc {
        CallPc::Hold => {
            let r = &s.repos[ri];
            if r.child && !cfg.mutants.no_group_rule {
                ret(s, Ret::Busy);
                return "busy LeftRunning".into();
            }
            if r.lock {
                ret(s, Ret::Busy);
                return "busy VcsMark".into();
            }
            match c.how {
                How::Resolve | How::Abandon => {
                    if r.marker.is_none() {
                        ret(s, Ret::NothingWritten);
                        return "nothing interrupted".into();
                    }
                    call(s).pc = if c.how == How::Abandon {
                        CallPc::Unmark
                    } else {
                        CallPc::RecoverMarked
                    };
                    return format!("recover({:?}) takes over the marker", c.how);
                }
                How::Run => {}
            }
            let fits = match c.op {
                CallOp::Integrate => r.at_start() && r.work == Work::Clean,
                CallOp::Resume => r.git.is_some(),
                CallOp::Restore(line) => plan_line(cfg, r) == Some(line),
            };
            if r.marker.is_some() || !fits {
                ret(s, Ret::Moved);
                return "compare refuses Moved".into();
            }
            call(s).pc = match c.op {
                CallOp::Restore(_) => CallPc::Keep,
                CallOp::Integrate | CallOp::Resume => CallPc::Mark,
            };
            "hold taken; compared".into()
        }
        CallPc::Keep => {
            let line = match c.op {
                CallOp::Restore(l) => l,
                CallOp::Integrate | CallOp::Resume => unreachable!(),
            };
            if !(line == Line::Cancel && cfg.mutants.cancel_unkept) {
                keep_edits(s, ri);
            }
            call(s).pc = CallPc::Mark;
            "keep-first restore point of the edits it writes over".into()
        }
        CallPc::Mark => {
            s.repos[ri].marker = Some(Marker {
                call: c.op,
                recovering: false,
            });
            call(s).pc = match c.op {
                CallOp::Integrate => {
                    let r = &mut s.repos[ri];
                    r.pairs.clear();
                    r.git = (!cfg.held).then_some(Git {
                        k: 0,
                        ph: Ph::Apply,
                        plan_edited: false,
                    });
                    if cfg.op == Op::Replay {
                        r.head = Some(Tip {
                            onto: true,
                            picks: Vec::new(),
                        });
                    }
                    let again = s.proc.is_some_and(|p| p.verb != Verb::Sync);
                    if cfg.carry && again && cfg.mutants.carry_base_unjournaled {
                        if let Some(head) = &mut s.repos[ri].head {
                            head.picks.push(Pick::Taken);
                        }
                    }
                    CallPc::Run
                }
                CallOp::Resume => {
                    continue_from(cfg, &mut s.repos[ri]);
                    CallPc::Run
                }
                CallOp::Restore(Line::Cancel) => CallPc::VcsAbort,
                CallOp::Restore(Line::MoveBack) => CallPc::W1,
            };
            "marker".into()
        }
        CallPc::Run => {
            if s.repos[ri].git.is_none() {
                call(s).pc = CallPc::Ran;
                return "git exits".into();
            }
            let runner = if c.how == How::Resolve {
                Runner::Recover
            } else {
                Runner::Rwv
            };
            let (more, l) = git_step(cfg, s, ri, runner);
            if !more {
                call(s).pc = CallPc::Ran;
            }
            l
        }
        CallPc::Ran => {
            call(s).pc = CallPc::Result;
            "the VCS process exited".into()
        }
        CallPc::VcsAbort => {
            if !(c.op == CallOp::Restore(Line::Cancel) && cfg.mutants.cancel_unkept) {
                keep_whole(s, ri);
            }
            vcs_abort(&mut s.repos[ri]);
            call(s).pc = match c.op {
                CallOp::Restore(_) => CallPc::W2,
                CallOp::Integrate | CallOp::Resume => CallPc::Result,
            };
            "the operation's tip and edits kept; the VCS's cancel".into()
        }
        CallPc::W1 => {
            call(s).pc = CallPc::W2;
            "files back to the starting state by the checking two-way form".into()
        }
        CallPc::W2 => {
            let r = &mut s.repos[ri];
            if r.branch != Tip::start() {
                if !cfg.mutants.restore_drops_tip {
                    let mut ids = BTreeSet::new();
                    r.branch.ids(&mut ids);
                    s.kept.extend(ids);
                }
                let r = &mut s.repos[ri];
                if !rwv_result(cfg, &r.branch) {
                    s.wrong = Some("abort moved a branch from a tip rwv did not write");
                }
                if !r.savepoint {
                    s.wrong = Some("abort moved a branch back with no starting state filed");
                }
                s.repos[ri].branch = Tip::start();
            }
            call(s).pc = CallPc::Result;
            "branch back at the starting state; the tip left kept".into()
        }
        CallPc::RecoverMarked => {
            if let Some(m) = s.repos[ri].marker.as_mut() {
                m.recovering = true;
            }
            call(s).pc = CallPc::Recover;
            "marker records recovering".into()
        }
        CallPc::Recover => recover(cfg, s, ri),
        CallPc::Result => {
            match c.op {
                CallOp::Integrate | CallOp::Resume => record_result(cfg, s, ri),
                CallOp::Restore(_) => s.repos[ri].rec = Rec::Restored,
            }
            call(s).pc = CallPc::Unmark;
            "result into the record".into()
        }
        CallPc::Unmark => {
            s.repos[ri].marker = None;
            let v = if c.how == How::Abandon {
                let mut ids = BTreeSet::new();
                let r = &s.repos[ri];
                r.branch.ids(&mut ids);
                if let Some(h) = &r.head {
                    h.ids(&mut ids);
                }
                s.kept.extend(ids);
                Ret::NothingWritten
            } else {
                match c.op {
                    CallOp::Integrate | CallOp::Resume => {
                        let r = &s.repos[ri];
                        if r.at_start() && matches!(r.rec, Rec::None | Rec::Cancelled) {
                            Ret::NothingWritten
                        } else {
                            ret_of(cfg, r)
                        }
                    }
                    CallOp::Restore(_) => Ret::Done,
                }
            };
            s.repos[ri].exited_by_kill = false;
            ret(s, v);
            "unmarked".into()
        }
    }
}

fn keep_edits(s: &mut S, ri: usize) {
    if let Work::Resolved(t) = s.repos[ri].work {
        s.kept.insert(t);
    }
}

/// A whole-state restore point: the checkout's HEAD as first parent, its edits
/// beside it.
fn keep_whole(s: &mut S, ri: usize) {
    keep_edits(s, ri);
    let mut ids = BTreeSet::new();
    let r = &s.repos[ri];
    r.branch.ids(&mut ids);
    if let Some(h) = &r.head {
        h.ids(&mut ids);
    }
    s.kept.extend(ids);
}

fn recover(cfg: &Cfg, s: &mut S, ri: usize) -> String {
    let m = s.repos[ri].marker.expect("recover runs under a marker");
    let r = &s.repos[ri];
    match m.call {
        CallOp::Integrate | CallOp::Resume => {
            if r.git.is_none() && r.at_start() {
                call(s).pc = CallPc::Unmark;
                "no VCS operation and the tip at S: NothingWritten".into()
            } else if r.git.is_none() && rwv_result(cfg, &r.branch) {
                call(s).pc = CallPc::Result;
                "the VCS operation is done: fold, Finished".into()
            } else if r.git.is_none() {
                ret(s, Ret::Moved);
                "the branch is at a tip of neither end: refused Moved".into()
            } else if r.stop_marked(cfg) {
                call(s).pc = CallPc::Result;
                "stopped with conflicts: LeftStopped".into()
            } else if cfg.mutants.recover_continues {
                call(s).pc = CallPc::Run;
                "cut short: recover continues it".into()
            } else {
                call(s).pc = CallPc::Result;
                "in progress without conflicts: LeftStopped, cut_short".into()
            }
        }
        CallOp::Restore(line) => {
            if r.at_start() {
                call(s).pc = CallPc::Result;
                "at the starting state: R".into()
            } else if line == Line::Cancel && r.git.is_some() {
                call(s).pc = CallPc::VcsAbort;
                "the cancel again".into()
            } else if line == Line::MoveBack && r.git.is_none() && rwv_result(cfg, &r.branch) {
                call(s).pc = CallPc::W2;
                "files per path; W2".into()
            } else {
                ret(s, Ret::Moved);
                "refused Moved".into()
            }
        }
    }
}

/// Abort's line for a repo, from what stands.
fn plan_line(cfg: &Cfg, r: &Repo) -> Option<Line> {
    if r.git.is_some() {
        matches!(r.rec, Rec::Stop { .. }).then_some(Line::Cancel)
    } else if r.at_start() {
        None
    } else if rwv_result(cfg, &r.branch) || cfg.mutants.abort_moves_foreign {
        Some(Line::MoveBack)
    } else {
        None
    }
}

fn start_call(s: &mut S, op: CallOp, how: How) {
    let p = proc(s);
    p.call = Some(Call {
        op,
        how,
        pc: CallPc::Hold,
    });
    p.ret = None;
}

fn recover_how(p: &Proc) -> How {
    if p.abandon {
        How::Abandon
    } else {
        How::Resolve
    }
}

fn core_step(cfg: &Cfg, s: &mut S) -> String {
    let p = s.proc.expect("a live verb");
    let nr = s.repos.len() as u8;
    match p.pc {
        CorePc::Start => match p.verb {
            Verb::Sync => {
                s.core = Some(Phase::Running);
                proc(s).pc = CorePc::File(0);
                "journal the operation".into()
            }
            Verb::Continue | Verb::TakeAsFinished => match s.core {
                None => {
                    end(s, None);
                    "nothing to continue".into()
                }
                Some(Phase::Aborting) => {
                    end(s, Some(Advice::Abort));
                    "an abort is under way: refused".into()
                }
                Some(Phase::Relocked) => {
                    proc(s).pc = CorePc::Sweep { remap: true };
                    "relocked already: the operation's own writes, the project's branch re-mapped, then alignment re-planned"
                        .into()
                }
                Some(Phase::Running) => {
                    proc(s).pc = CorePc::File(0);
                    "continue: file any starting state missing, the first filing standing".into()
                }
            },
            Verb::Abort => match s.core {
                None => {
                    end(s, None);
                    "nothing to abort".into()
                }
                Some(Phase::Relocked) => {
                    proc(s).pc = CorePc::Sweep { remap: false };
                    "relocked: the operation's own writes, then it finishes, alignment re-planned"
                        .into()
                }
                Some(_) => {
                    s.core = Some(Phase::Aborting);
                    proc(s).pc = CorePc::Classify;
                    "journal the abort".into()
                }
            },
        },
        CorePc::File(i) => {
            let unfiled = cfg.mutants.savepoint_unfiled && i + 1 == nr;
            let r = &mut s.repos[i as usize];
            r.savepoint = r.savepoint || !unfiled;
            proc(s).pc = if i + 1 < nr {
                CorePc::File(i + 1)
            } else {
                CorePc::Classify
            };
            format!("starting state filed in repo {i}")
        }
        CorePc::Intent => {
            if !s.repos[p.r as usize].savepoint {
                s.wrong = Some("an integration started in a repo with no starting state filed");
            }
            s.repos[p.r as usize].intent = true;
            proc(s).pc = CorePc::Classify;
            start_call(s, CallOp::Integrate, How::Run);
            format!("intent journaled; integrate repo {}", p.r)
        }
        CorePc::Classify if s.core == Some(Phase::Aborting) => abort_classify(cfg, s),
        CorePc::Classify => classify(cfg, s),
        CorePc::Relock => {
            proc(s).pc = if cfg.mutants.relock_write_first {
                CorePc::RelockWrite
            } else {
                CorePc::RelockJournal
            };
            "every repo integrated: relock".into()
        }
        CorePc::RelockJournal => {
            s.relock_intent = true;
            proc(s).pc = if cfg.mutants.relock_write_first {
                CorePc::RelockDone
            } else {
                CorePc::RelockWrite
            };
            "relock intent journaled".into()
        }
        CorePc::RelockWrite => {
            if matches!(s.proj, ProjLock::Committed { .. }) && !cfg.mutants.relock_no_skip {
                proc(s).pc = relock_after_commit(cfg);
                return "the project's tip holds the lock already: nothing written".into();
            }
            s.proj = ProjLock::Written;
            proc(s).pc = CorePc::RelockCommit;
            "core writes rwv.lock in the project checkout".into()
        }
        CorePc::RelockCommit => {
            s.proj = ProjLock::Committed {
                keyed: s.relock_intent,
            };
            s.relock_commits += 1;
            if s.relock_commits > 1 {
                s.wrong = Some("the relock committed the lock a second time");
            }
            proc(s).pc = relock_after_commit(cfg);
            "commit rwv.lock".into()
        }
        CorePc::RelockDone => {
            for (i, r) in s.repos.iter().enumerate() {
                let (complete, _) = fold(cfg, r);
                let ok = r.git.is_none()
                    && r.marker.is_none()
                    && (r.accepted
                        || matches!(&r.rec, Rec::Done { tip, complete: true } if *tip == r.branch)
                        || complete && !matches!(r.rec, Rec::Done { .. }));
                if !ok {
                    s.untruthful =
                        Some("core relocked a repo whose record does not account for its tip");
                }
                if r.branch.picks.contains(&Pick::Foreign) && !r.accepted {
                    s.untruthful = Some("the relock pins a commit the operation did not write");
                }
                s.lock[i] = r.branch.clone();
            }
            s.core = Some(Phase::Relocked);
            proc(s).pc = if cfg.mutants.align_after_drop {
                CorePc::Release
            } else {
                CorePc::Align(0, AlignPc::Hold)
            };
            "relock".into()
        }
        CorePc::Rewrite(n) => match n {
            0 => {
                s.proj_rewrite = ProjRewrite::Marked;
                proc(s).pc = CorePc::Rewrite(1);
                "re-map: the rewrite bring marked under the integration's key".into()
            }
            1 => {
                s.proj_rewrite = ProjRewrite::Moved;
                proc(s).pc = CorePc::Rewrite(2);
                "re-map: the project's branch moved to the rewrite".into()
            }
            2 => {
                s.proj_record = ProjRecord::Integrated { rewritten: true };
                proc(s).pc = CorePc::Rewrite(3);
                "re-map: the integration's record names the rewrite".into()
            }
            _ => {
                s.proj_rewrite = ProjRewrite::Rewritten;
                proc(s).pc = CorePc::Align(0, AlignPc::Hold);
                "re-map: the rewrite bring unmarked".into()
            }
        },
        CorePc::Sweep { remap } => {
            proc(s).pc = if remap {
                CorePc::Remap
            } else {
                CorePc::Align(0, AlignPc::Hold)
            };
            if cfg.mutants.in_place_first {
                return "resume: the steps take up their own writes".into();
            }
            let mut finished = 0;
            if s.proj_rewrite == ProjRewrite::Marked
                && !s.proj_typed.is_empty()
                && !cfg.mutants.rewrite_over_commits
            {
                s.proj_rewrite = ProjRewrite::Recorded;
                finished += 1;
            } else if matches!(s.proj_rewrite, ProjRewrite::Marked | ProjRewrite::Moved) {
                if s.proj_rewrite == ProjRewrite::Marked {
                    s.proj_typed.clear();
                }
                s.proj_rewrite = ProjRewrite::Rewritten;
                s.proj_record = if cfg.mutants.recover_writes_brought {
                    ProjRecord::Brought
                } else {
                    ProjRecord::Integrated { rewritten: true }
                };
                finished += 1;
            }
            for r in s.repos.iter_mut() {
                if let Some(m) = r.align_marker.clone().filter(|m| m.keyed) {
                    r.aligned = m.to;
                    r.aligned_torn = false;
                    r.align_marker = None;
                    finished += 1;
                }
            }
            format!("resume: {finished} of the operation's own interrupted brings finished")
        }
        CorePc::Remap => {
            proc(s).pc = CorePc::Align(0, AlignPc::Hold);
            let on_written = s.proj_typed.is_empty();
            if !on_written && cfg.mutants.remap_unless_written {
                s.proj = ProjLock::Clean;
                s.proj_typed.clear();
                return "re-map: the branch's head is not a commit the replay wrote: back to the recorded tip".into();
            }
            if on_written && s.proj_rewrite == ProjRewrite::Recorded {
                proc(s).pc = CorePc::Rewrite(0);
                "re-map: the replay's recorded tip is rewritten to carry the relock".into()
            } else if on_written {
                "re-map: the branch at what the operation wrote".into()
            } else {
                "re-map: the branch was built on the recorded tip: nothing moves".into()
            }
        }
        CorePc::Align(i, pc) => align_step(s, i, pc, cfg.mutants.in_place_first),
        CorePc::Release => {
            for r in s.repos.iter_mut() {
                r.rec = Rec::None;
                r.pairs.clear();
                if !cfg.mutants.release_skips_brings {
                    r.align_rec = false;
                }
            }
            proc(s).pc = CorePc::Drop;
            "release the records".into()
        }
        CorePc::Drop => {
            let aborting = s.core == Some(Phase::Aborting);
            let lined: Vec<bool> = s.repos.iter().map(|r| r.intent).collect();
            for (i, r) in s.repos.iter_mut().enumerate() {
                if !(cfg.mutants.drop_per_line && aborting && !lined[i]) {
                    r.savepoint = false;
                }
                r.intent = false;
                r.accepted = false;
                r.told_cut = false;
            }
            if aborting
                && s.repos
                    .iter()
                    .any(|r| !r.at_start() && rwv_result(cfg, &r.branch))
            {
                s.wrong = Some("abort finished with a repo still at rwv's result");
            }
            if aborting && s.lock.iter().any(|t| *t != Tip::start()) {
                s.untruthful = Some("abort ended with the lock naming another tip");
            }
            s.core = None;
            if cfg.mutants.align_after_drop && !aborting {
                proc(s).pc = CorePc::Align(0, AlignPc::Hold);
                return "drop the starting states; alignment follows".into();
            }
            end(s, None);
            "drop the starting states; the operation ends".into()
        }
    }
}

/// Alignment, inside the record after the relock: each repo's checkout
/// brought to the lock by a bracketed bring carrying the operation's key.
/// The operation's own interrupted bring is finished first; one no key of
/// the operation names refuses, for `rwv doctor --fix`.
fn align_step(s: &mut S, i: u8, pc: AlignPc, in_place_first: bool) -> String {
    let ri = i as usize;
    let next = |s: &mut S| {
        if ri + 1 < s.repos.len() {
            proc(s).pc = CorePc::Align(i + 1, AlignPc::Hold);
        } else if s.core.is_some() {
            proc(s).pc = CorePc::Release;
        } else {
            end(s, None);
        }
    };
    match pc {
        AlignPc::Hold => {
            if in_place_first && s.repos[ri].aligned == s.lock[ri] {
                next(s);
                return format!("align repo {ri}: at the lock");
            }
            if let Some(m) = s.repos[ri].align_marker.clone() {
                if m.keyed && s.core.is_some() {
                    let r = &mut s.repos[ri];
                    r.aligned = m.to;
                    r.aligned_torn = false;
                    r.align_marker = None;
                    return format!(
                        "align repo {ri}: the operation's own interrupted bring finished"
                    );
                }
                end(s, Some(Advice::Retry));
                return format!(
                    "align repo {ri}: a bring no key of the operation names refuses Interrupted"
                );
            }
            if s.repos[ri].aligned != s.lock[ri] {
                proc(s).pc = CorePc::Align(i, AlignPc::Mark);
                return format!("align repo {ri}: compared; bring the checkout to the lock");
            }
            next(s);
            format!("align repo {ri}: at the lock")
        }
        AlignPc::Mark => {
            let keyed = s.core.is_some();
            s.repos[ri].align_marker = Some(AlignMarker {
                to: s.lock[ri].clone(),
                keyed,
            });
            proc(s).pc = CorePc::Align(i, AlignPc::Write);
            format!(
                "align repo {ri}: marker{}",
                if keyed {
                    " under the key"
                } else {
                    " with no key"
                }
            )
        }
        AlignPc::Write => {
            let to = s.repos[ri]
                .align_marker
                .as_ref()
                .expect("marked")
                .to
                .clone();
            s.repos[ri].aligned = to;
            proc(s).pc = CorePc::Align(i, AlignPc::Unmark);
            format!("align repo {ri}: files and HEAD at the lock")
        }
        AlignPc::Unmark => {
            if s.repos[ri].align_marker.as_ref().is_some_and(|m| m.keyed) {
                s.repos[ri].align_rec = true;
            }
            s.repos[ri].align_marker = None;
            next(s);
            format!("align repo {ri}: unmarked")
        }
    }
}

fn classify(cfg: &Cfg, s: &mut S) -> String {
    let p = s.proc.expect("a live verb");
    let ri = p.r as usize;
    if let Some(v) = p.ret {
        proc(s).ret = None;
        match v {
            Ret::Done | Ret::NothingWritten => {}
            Ret::Stopped => {
                end(s, Some(Advice::Resolve));
                return format!("repo {ri} stopped with conflicts: the verb ends");
            }
            Ret::CutShort if !cfg.mutants.continue_past_cut_short => {
                s.repos[ri].told_cut = true;
                end(s, Some(Advice::CheckCutShort));
                return format!("repo {ri} cut short: the verb ends naming what to check");
            }
            Ret::CutShort => {}
            Ret::Moved => {
                let interrupted = s.repos[ri].marker.is_some();
                end(
                    s,
                    Some(if interrupted {
                        Advice::AbandonInterrupted
                    } else {
                        Advice::Abort
                    }),
                );
                return format!("repo {ri} refused Moved: the verb ends");
            }
            Ret::Busy => {
                let a = if s.repos[ri].lock {
                    Advice::ClearMark
                } else {
                    Advice::Retry
                };
                end(s, Some(a));
                return format!("repo {ri} busy: the verb ends");
            }
        }
    }
    if ri == s.repos.len() {
        proc(s).pc = CorePc::Relock;
        return "every repo integrated".into();
    }
    let r = &s.repos[ri];
    if r.child || r.lock {
        start_call(s, CallOp::Integrate, How::Resolve);
        return format!("repo {ri}: the hold decides");
    }
    if let Some(m) = r.marker {
        start_call(s, m.call, recover_how(&p));
        return format!("repo {ri} interrupted: recover");
    }
    if !r.intent {
        proc(s).pc = CorePc::Intent;
        return format!("repo {ri}: next");
    }
    if r.git.is_some() {
        if matches!(r.rec, Rec::Stop { cut: true })
            && r.work == Work::Debris
            && !r.told_cut
            && !cfg.mutants.continue_past_cut_short
        {
            s.repos[ri].told_cut = true;
            end(s, Some(Advice::CheckCutShort));
            return format!("repo {ri} cut short: the verb ends naming what to check");
        }
        if r.work == Work::Markers {
            end(s, Some(Advice::Resolve));
            return format!("repo {ri} still unresolved");
        }
        start_call(s, CallOp::Resume, How::Run);
        return format!("repo {ri} stopped: resume(Continue)");
    }
    if r.at_start() && !(cfg.held && matches!(r.rec, Rec::Done { .. })) {
        start_call(s, CallOp::Integrate, How::Run);
        return format!("repo {ri} at its start: integrate (again)");
    }
    if cfg.mutants.foreign_unchecked && matches!(r.rec, Rec::Stop { .. }) {
        let tip = r.branch.clone();
        s.repos[ri].rec = Rec::Done {
            tip,
            complete: true,
        };
        proc(s).r += 1;
        return format!("repo {ri}: its stop is gone: concluded as the branch stands");
    }
    let (complete, truthful) = fold(cfg, r);
    if complete && !truthful {
        s.untruthful = Some("the record says complete and maps a pick wrongly");
    }
    if complete || r.accepted || cfg.mutants.relock_incomplete {
        proc(s).r += 1;
        return format!("repo {ri} done (record complete)");
    }
    if p.verb == Verb::TakeAsFinished {
        s.repos[ri].accepted = true;
        proc(s).r += 1;
        return format!("repo {ri}: --take-as-finished takes the branch as the result");
    }
    end(s, Some(Advice::TakeAsFinishedOrAbort));
    format!("repo {ri}: the record cannot account for the branch: refused")
}

fn relock_after_commit(cfg: &Cfg) -> CorePc {
    if cfg.mutants.relock_write_first {
        CorePc::RelockJournal
    } else {
        CorePc::RelockDone
    }
}

/// Abort's line for the project checkout before the relock is past: core's
/// uncommitted write or the operation's own relock commit goes back to the
/// starting state, kept first.
fn abort_project(s: &mut S) -> &'static str {
    match s.proj {
        ProjLock::Clean => "the project checkout holds no relock",
        ProjLock::Written => {
            s.proj = ProjLock::Clean;
            "the project's uncommitted relock put back, kept first"
        }
        ProjLock::Committed { keyed: true } => {
            s.proj = ProjLock::Clean;
            s.relock_commits = 0;
            "the operation's relock commit moved back, kept first"
        }
        ProjLock::Committed { keyed: false } => {
            s.wrong = Some("abort cannot tell the relock's commit for the operation's own");
            "a relock commit no record names: left"
        }
    }
}

fn abort_classify(cfg: &Cfg, s: &mut S) -> String {
    let p = s.proc.expect("a live verb");
    let ri = p.r as usize;
    if let Some(v) = p.ret {
        proc(s).ret = None;
        let skip = match v {
            Ret::Done | Ret::NothingWritten => None,
            Ret::Moved => Some(Advice::AbandonInterrupted),
            Ret::Busy => Some(if s.repos[ri].lock {
                Advice::ClearMark
            } else {
                Advice::Retry
            }),
            Ret::Stopped | Ret::CutShort => None,
        };
        if let Some(a) = skip {
            let pr = proc(s);
            pr.skipped = Some(pr.skipped.map_or(a, |b| b.min(a)));
            pr.r += 1;
            return format!("repo {ri}: line {a:?}; kept for later");
        }
    }
    if ri == s.repos.len() {
        if let Some(a) = p.skipped {
            end(s, Some(a));
            return "abort ends with targets left; the key kept".into();
        }
        let line = abort_project(s);
        s.relock_intent = false;
        proc(s).pc = CorePc::Release;
        return format!("every target restored; {line}");
    }
    let r = &s.repos[ri];
    if r.child || r.lock || r.marker.is_some() {
        let op = r.marker.map_or(CallOp::Integrate, |m| m.call);
        start_call(s, op, recover_how(&p));
        return format!("repo {ri}: recover first");
    }
    match plan_line(cfg, r) {
        Some(line) => {
            start_call(s, CallOp::Restore(line), How::Run);
            format!("repo {ri}: restore line {line:?}")
        }
        None => {
            proc(s).r += 1;
            format!("repo {ri}: untouched or foreign; left")
        }
    }
}

fn step(cfg: &Cfg, s: &mut S) -> String {
    let p = s.proc.expect("a live verb");
    let label = format!("rwv {:?}", p.verb);
    let what = if let Some(c) = p.call {
        format!("[repo {} {:?}.{:?}] {}", p.r, c.op, c.pc, call_step(cfg, s))
    } else {
        core_step(cfg, s)
    };
    format!("{label}: {what}")
}

fn child_step(cfg: &Cfg, s: &mut S, ri: usize) -> String {
    let (more, l) = git_step(cfg, s, ri, Runner::Rwv);
    if !more {
        s.repos[ri].child = false;
    }
    format!("git a killed rwv left running in repo {ri}: {l}")
}

fn present(s: &S) -> BTreeSet<u8> {
    let mut out = s.kept.clone();
    out.extend(s.proj_typed.iter().copied());
    for r in &s.repos {
        r.branch.ids(&mut out);
        if let Some(h) = &r.head {
            h.ids(&mut out);
        }
        if let Work::Resolved(t) = r.work {
            out.insert(t);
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
    s.proc.is_none()
        && s.core.is_none()
        && !matches!(s.proj_rewrite, ProjRewrite::Marked | ProjRewrite::Moved)
        && s.repos.iter().all(|r| {
            r.marker.is_none() && r.align_marker.is_none() && !r.child && !r.lock && r.git.is_none()
        })
}

fn quiet(s: &S) -> bool {
    s.proc.is_none()
}

/// The operator's own actions on one repo; `budget` ones spend `hand`.
fn operator(cfg: &Cfg, s: &S) -> Vec<(S, String)> {
    let mut out = Vec::new();
    let running = s.proc.is_some();
    if !running
        && s.hand_left > 0
        && s.core.is_some()
        && matches!(s.proj, ProjLock::Committed { .. })
    {
        let mut t = s.clone();
        t.hand_left -= 1;
        t.proj_typed.push(t.next_id);
        t.obl.insert(t.next_id);
        t.next_id += 1;
        out.push((
            t,
            format!(
                "operator commits T{} on the project's branch at the stop",
                s.next_id
            ),
        ));
    }
    for ri in 0..s.repos.len() {
        let r = &s.repos[ri];
        let mid_vcs = r.child || running && s.proc.is_some_and(|p| p.r as usize == ri);
        if r.git.is_some() && r.work == Work::Markers && !mid_vcs {
            let mut t = s.clone();
            t.repos[ri].work = Work::Resolved(t.next_id);
            t.obl.insert(t.next_id);
            t.next_id += 1;
            out.push((
                t,
                format!("operator resolves repo {ri} with T{}", s.next_id),
            ));
        }
        if running {
            if cfg.concurrent && matches!(r.work, Work::Resolved(_)) {
                let mut t = s.clone();
                t.repos[ri].work = Work::Resolved(t.next_id);
                t.obl.insert(t.next_id);
                t.next_id += 1;
                out.push((
                    t,
                    format!(
                        "operator retypes repo {ri}'s resolution as T{} while rwv runs",
                        s.next_id
                    ),
                ));
            }
            continue;
        }
        if r.git.is_some() && r.work == Work::Debris && !r.child {
            let mut t = s.clone();
            t.repos[ri].work = Work::Applied;
            out.push((
                t,
                format!("operator checks repo {ri} and redoes the cut-short step's write"),
            ));
        }
        if r.lock && !r.child {
            let mut t = s.clone();
            t.repos[ri].lock = false;
            out.push((t, format!("operator removes repo {ri}'s index.lock")));
        }
        if r.child || r.marker.is_some() {
            continue;
        }
        if s.hand_left > 0 && r.git.is_some() {
            let mut t = s.clone();
            t.hand_left -= 1;
            if t.repos[ri].work != Work::Markers {
                run_to_exit(cfg, &mut t, ri, Runner::Hand);
                out.push((
                    t,
                    format!("operator continues repo {ri}'s VCS operation by hand"),
                ));
            }
            let mut t = s.clone();
            t.hand_left -= 1;
            let tr = &mut t.repos[ri];
            let mut tip = tr.head.take().unwrap_or_else(|| tr.branch.clone());
            tip.picks.push(Pick::Foreign);
            tr.branch = tip;
            tr.git = None;
            tr.at_break = false;
            tr.work = Work::Clean;
            out.push((
                t,
                format!("a foreign tool ends repo {ri}'s stop and commits on its HEAD"),
            ));
            let mut t = s.clone();
            t.hand_left -= 1;
            vcs_abort(&mut t.repos[ri]);
            out.push((
                t,
                format!("operator cancels repo {ri}'s VCS operation by hand"),
            ));
            if r.conflicted() && cfg.op != Op::Merge {
                let mut t = s.clone();
                t.hand_left -= 1;
                let g = t.repos[ri].git.expect("checked");
                t.repos[ri].work = Work::Clean;
                t.repos[ri].at_break = false;
                t.repos[ri].git = match cfg.op {
                    Op::Replay => Some(Git { ph: Ph::Exec, ..g }),
                    Op::Merge | Op::Copy => next_ph(cfg, g.k),
                };
                if t.repos[ri].git.is_some() {
                    run_to_exit(cfg, &mut t, ri, Runner::Hand);
                }
                out.push((
                    t,
                    format!("operator skips repo {ri}'s stopped pick by hand"),
                ));
            }
            if cfg.op == Op::Replay && r.git.is_some_and(|g| !g.plan_edited) {
                let mut t = s.clone();
                t.hand_left -= 1;
                if let Some(g) = t.repos[ri].git.as_mut() {
                    g.plan_edited = true;
                }
                out.push((
                    t,
                    format!("operator adds a commit to repo {ri}'s replay plan"),
                ));
            }
        }
        if s.hand_left > 0 && cfg.op == Op::Replay && r.intent && !r.pairs.is_empty() {
            let mut t = s.clone();
            t.hand_left -= 1;
            t.repos[ri].pairs.clear();
            out.push((t, format!("operator deletes repo {ri}'s pick record file")));
        }
        if s.moves_left > 0 && r.git.is_none() && r.branch.picks != [Pick::Foreign] {
            let mut t = s.clone();
            t.moves_left -= 1;
            t.repos[ri].branch = Tip {
                onto: false,
                picks: vec![Pick::Foreign],
            };
            out.push((
                t,
                format!("operator moves repo {ri}'s branch to a tip of their own"),
            ));
        }
    }
    out
}

fn verb(s: &S, v: Verb, abandon: bool) -> S {
    let mut t = s.clone();
    t.advice = None;
    t.proc = Some(Proc {
        verb: v,
        abandon,
        r: 0,
        pc: CorePc::Start,
        call: None,
        ret: None,
        skipped: None,
    });
    t
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Policy {
    Continue,
    Abort,
}

pub struct IntegrateModel {
    cfg: Cfg,
    recovers: RecoveryCache,
}

impl IntegrateModel {
    pub fn new(cfg: Cfg) -> Self {
        Self {
            cfg,
            recovers: RecoveryCache::default(),
        }
    }

    /// The operator follows the advice: continue (or, with `Abort`,
    /// abort) until the operation is gone, resolving, checking, clearing
    /// the VCS's mark and taking the named flags as each refusal says.
    fn drive(&self, start: &S, policy: Policy) -> Result<usize, (Vec<String>, String)> {
        let mut s = start.clone();
        let mut trace = Vec::new();
        let mut seen = BTreeSet::new();
        let mut path = Vec::new();
        let aborting = policy == Policy::Abort;
        for n in 0..400 {
            if goal(&s) {
                return Ok(self.remember(&path, aborting, n));
            }
            let key = fingerprint(&s);
            let known = self.recovers.get(key ^ u64::from(aborting));
            if let Some(rest) = known {
                return Ok(self.remember(&path, aborting, n + rest));
            }
            path.push(key);
            if !seen.insert(key) {
                return Err((trace, "cycle: the advised recovery revisits a state".into()));
            }
            let (t, l) = self.advised(&s, policy);
            trace.push(l);
            if loss(&t) {
                return Err((trace, "LOSS during recovery".into()));
            }
            if let Some(w) = t.wrong.or(t.untruthful) {
                return Err((trace, format!("during recovery: {w}")));
            }
            s = t;
        }
        Err((trace, "no convergence in 400 steps".into()))
    }

    fn advised(&self, s: &S, policy: Policy) -> (S, String) {
        let cfg = &self.cfg;
        if s.proc.is_some() {
            let mut t = s.clone();
            let l = step(cfg, &mut t);
            return (t, l);
        }
        if let Some(ri) = s.repos.iter().position(|r| r.child) {
            let mut t = s.clone();
            let l = child_step(cfg, &mut t, ri);
            return (t, l);
        }
        if let Some(ri) = s.repos.iter().position(|r| r.lock) {
            let mut t = s.clone();
            t.repos[ri].lock = false;
            return (
                t,
                format!("operator removes repo {ri}'s index.lock (advised)"),
            );
        }
        for (ri, r) in s.repos.iter().enumerate() {
            if r.git.is_some() && r.marker.is_none() && r.work == Work::Debris {
                let mut t = s.clone();
                t.repos[ri].work = Work::Applied;
                return (
                    t,
                    format!(
                        "operator checks repo {ri} and redoes the cut-short step's write (advised)"
                    ),
                );
            }
            if r.git.is_some()
                && r.marker.is_none()
                && r.work == Work::Markers
                && policy == Policy::Continue
            {
                let mut t = s.clone();
                t.repos[ri].work = Work::Resolved(t.next_id);
                t.obl.insert(t.next_id);
                t.next_id += 1;
                return (t, format!("operator resolves repo {ri} (advised)"));
            }
        }
        let aborting = s.core == Some(Phase::Aborting)
            || policy == Policy::Abort
            || s.advice == Some(Advice::Abort);
        let abandon = s.advice == Some(Advice::AbandonInterrupted);
        let v = if aborting {
            Verb::Abort
        } else if s.advice == Some(Advice::TakeAsFinishedOrAbort) {
            Verb::TakeAsFinished
        } else {
            Verb::Continue
        };
        (
            verb(s, v, abandon),
            format!(
                "operator runs {v:?}{}",
                if abandon {
                    " --abandon-interrupted"
                } else {
                    ""
                }
            ),
        )
    }

    fn remember(&self, path: &[u64], aborting: bool, total: usize) -> usize {
        for (i, key) in path.iter().enumerate() {
            self.recovers.put(*key ^ u64::from(aborting), total - i);
        }
        total
    }

    fn initial_one(&self, masks: &[u8]) -> (S, String) {
        let cfg = &self.cfg;
        let repos: Vec<Repo> = masks
            .iter()
            .map(|&mask| Repo {
                mask,
                branch: Tip::start(),
                head: None,
                git: None,
                work: Work::Clean,
                pairs: Vec::new(),
                marker: None,
                child: false,
                lock: false,
                rec: Rec::None,
                savepoint: false,
                intent: false,
                accepted: false,
                told_cut: false,
                exited_by_kill: false,
                at_break: false,
                aligned: Tip::start(),
                aligned_torn: false,
                align_marker: None,
                align_rec: false,
            })
            .collect();
        let s = S {
            lock: vec![Tip::start(); repos.len()],
            repos,
            core: None,
            kept: BTreeSet::new(),
            proc: None,
            advice: None,
            obl: BTreeSet::new(),
            next_id: 0,
            hand_left: cfg.hand,
            moves_left: cfg.moves,
            kills: 0,
            proj: ProjLock::Clean,
            proj_typed: Vec::new(),
            proj_rewrite: ProjRewrite::Recorded,
            proj_record: ProjRecord::Integrated { rewritten: false },
            relock_intent: false,
            relock_commits: 0,
            wrong: None,
            untruthful: None,
        };
        (
            verb(&s, Verb::Sync, false),
            format!("conflict masks {masks:?}"),
        )
    }
}

impl Model for IntegrateModel {
    type State = S;

    fn budget(&self, s: &S) -> Budget {
        [
            self.cfg.kills.saturating_sub(s.kills),
            s.hand_left,
            s.moves_left,
            0,
            0,
            0,
            0,
            0,
        ]
    }

    fn set_budget(&self, s: &mut S, b: Budget) {
        s.kills = self.cfg.kills - b[0];
        s.hand_left = b[1];
        s.moves_left = b[2];
    }

    fn canonical(&self, s: &mut S) {
        fn tip(t: &mut Tip, r: &mut Renaming) {
            for p in t.picks.iter_mut() {
                if let Pick::Img(_, Res::Typed(x)) = p {
                    r.name(x);
                }
            }
        }
        let obl = s.obl.clone();
        s.kept.retain(|t| obl.contains(t));
        let mut r = Renaming::default();
        for repo in s.repos.iter_mut() {
            tip(&mut repo.branch, &mut r);
            if let Some(h) = repo.head.as_mut() {
                tip(h, &mut r);
            }
            if let Work::Resolved(x) = &mut repo.work {
                r.name(x);
            }
            if let Rec::Done { tip: t, .. } = &mut repo.rec {
                tip(t, &mut r);
            }
            tip(&mut repo.aligned, &mut r);
            if let Some(m) = repo.align_marker.as_mut() {
                tip(&mut m.to, &mut r);
            }
        }
        for l in s.lock.iter_mut() {
            tip(l, &mut r);
        }
        for x in s.proj_typed.iter_mut() {
            r.name(x);
        }
        let mut both: BTreeSet<u8> = s.obl.intersection(&s.kept).copied().collect();
        r.set(&mut both);
        r.set(&mut s.obl);
        r.set(&mut s.kept);
        s.next_id = r.next();
    }

    fn initial(&self) -> Vec<(S, String)> {
        let cfg = &self.cfg;
        let all: Vec<u8> = match cfg.conflicts {
            Some(m) => vec![m],
            None => (0..(1u8 << cfg.n())).collect(),
        };
        let mut out = Vec::new();
        match cfg.repos {
            1 => {
                for &a in &all {
                    out.push(self.initial_one(&[a]));
                }
            }
            _ => {
                for &a in &all {
                    for &b in &all {
                        out.push(self.initial_one(&[a, b]));
                    }
                }
            }
        }
        out
    }

    fn successors(&self, s: &S) -> Vec<(S, String)> {
        let cfg = &self.cfg;
        let mut out = Vec::new();
        match s.proc {
            Some(p) => {
                let mut t = s.clone();
                let l = step(cfg, &mut t);
                out.push((t, l));
                let killed_from = out.len();
                let mut k = s.clone();
                k.proc = None;
                out.push((k, "KILL rwv and its VCS process".into()));
                if let Some(c) = p.call {
                    let ri = p.r as usize;
                    if c.pc == CallPc::Run && s.repos[ri].git.is_some() {
                        let mut a = s.clone();
                        a.proc = None;
                        a.repos[ri].child = true;
                        out.push((a, "KILL rwv alone; its git runs on".into()));
                        let mut g = s.clone();
                        g.repos[ri].exited_by_kill = true;
                        if let Some(Call { pc, .. }) = g.proc.as_mut().and_then(|p| p.call.as_mut())
                        {
                            *pc = CallPc::Ran;
                        }
                        if s.repos[ri].git.is_some_and(|x| x.ph == Ph::Apply) {
                            g.repos[ri].work = Work::Debris;
                            g.repos[ri].git = s.repos[ri].git.map(|x| Git {
                                ph: Ph::Commit,
                                ..x
                            });
                            out.push((
                                g,
                                "KILL git alone inside a pick's write; rwv lives and reads its exit"
                                    .into(),
                            ));
                        } else {
                            out.push((
                                g,
                                "KILL git alone between its steps; rwv lives and reads its exit"
                                    .into(),
                            ));
                        }
                        if s.repos[ri].git.is_some_and(|g| g.ph == Ph::Apply) {
                            let mut d = s.clone();
                            d.proc = None;
                            d.repos[ri].work = Work::Debris;
                            d.repos[ri].git = s.repos[ri].git.map(|g| Git {
                                ph: Ph::Commit,
                                ..g
                            });
                            out.push((
                                d.clone(),
                                "KILL git inside a pick's write (partial result)".into(),
                            ));
                            d.repos[ri].lock = true;
                            out.push((d, "KILL the group while git holds index.lock".into()));
                        }
                        let finishing = s.repos[ri]
                            .git
                            .is_some_and(|g| g.ph == Ph::ExecRun && next_ph(cfg, g.k).is_none());
                        if finishing {
                            let mut d = s.clone();
                            d.proc = None;
                            if let Some(h) = d.repos[ri].head.clone() {
                                d.repos[ri].branch = h;
                            }
                            out.push((
                                d,
                                "KILL git between its replay's branch move and the removal of its state"
                                    .into(),
                            ));
                        }
                    }
                }
                if let CorePc::Align(i, AlignPc::Write) = p.pc {
                    let mut d = s.clone();
                    d.proc = None;
                    d.repos[i as usize].aligned_torn = true;
                    out.push((
                        d,
                        "KILL inside alignment's write (files part written)".into(),
                    ));
                }
                for (t, _) in out.iter_mut().skip(killed_from) {
                    t.kills += 1;
                }
            }
            None => {
                if s.core.is_some() {
                    let abandon = s.advice == Some(Advice::AbandonInterrupted);
                    out.push((
                        verb(s, Verb::Continue, abandon),
                        "operator runs --continue".into(),
                    ));
                    out.push((
                        verb(s, Verb::Abort, abandon),
                        "operator runs rwv abort".into(),
                    ));
                    if s.advice == Some(Advice::TakeAsFinishedOrAbort) {
                        out.push((
                            verb(s, Verb::TakeAsFinished, false),
                            "operator runs --continue --take-as-finished".into(),
                        ));
                    }
                }
            }
        }
        for ri in 0..s.repos.len() {
            if s.repos[ri].child {
                let mut t = s.clone();
                let l = child_step(cfg, &mut t, ri);
                out.push((t, l));
            }
        }
        for (mut t, l) in operator(cfg, s) {
            release_own(s, &mut t);
            out.push((t, l));
        }
        out
    }

    fn check(&self, t: &S, label: &str) -> Vec<Violation> {
        let mut v = Vec::new();
        if t.proc.is_none()
            && t.core.is_none()
            && t.repos
                .iter()
                .any(|r| r.align_rec || !matches!(r.rec, Rec::None))
        {
            v.push(Violation {
                kind: "STALE-RECORD",
                key: "a record keyed to the operation outlives it".into(),
                recovery: None,
            });
        }
        if t.repos.iter().any(|r| {
            r.branch.picks.contains(&Pick::Taken)
                || r.head
                    .as_ref()
                    .is_some_and(|h| h.picks.contains(&Pick::Taken))
        }) {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "a carry replayed a commit below its base".into(),
                recovery: None,
            });
        }
        if t.proj_record == ProjRecord::Brought {
            v.push(Violation {
                kind: "RECORD-UNTRUTHFUL",
                key: "a bring's outcome written over the integration's record under its key".into(),
                recovery: None,
            });
        }
        if t.proc.is_none()
            && t.core.is_none()
            && matches!(t.proj_rewrite, ProjRewrite::Marked | ProjRewrite::Moved)
        {
            v.push(Violation {
                kind: "STALE-MARKER",
                key: "the re-map's rewrite marker stands with the operation's record gone".into(),
                recovery: None,
            });
        }
        let twice = |tip: &Tip| {
            let mut ks: Vec<u8> = tip
                .picks
                .iter()
                .filter_map(|p| match p {
                    Pick::Img(k, _) => Some(*k),
                    Pick::Foreign | Pick::Taken => None,
                })
                .collect();
            let n = ks.len();
            ks.sort();
            ks.dedup();
            ks.len() != n
        };
        if t.repos
            .iter()
            .any(|r| twice(&r.branch) || r.head.as_ref().is_some_and(twice))
        {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "a pick committed twice".into(),
                recovery: None,
            });
        }
        if t.proc.is_none() && t.core.is_none() && t.repos.iter().any(|r| r.savepoint) {
            v.push(Violation {
                kind: "STALE-MARKER",
                key: "a starting state outlives its operation".into(),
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
        if let Some(w) = t.wrong {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: w.into(),
                recovery: None,
            });
        }
        if let Some(w) = t.untruthful {
            v.push(Violation {
                kind: "RECORD-UNTRUTHFUL",
                key: w.into(),
                recovery: None,
            });
        }
        if t.proc.is_none() && t.core.is_none() && t.repos.iter().any(|r| r.align_marker.is_some())
        {
            v.push(Violation {
                kind: "STALE-MARKER",
                key: "an alignment marker stands with the operation's record gone: no --continue or abort can finish it".into(),
                recovery: None,
            });
        }
        if t.proc.is_none()
            && t.core.is_none()
            && t.repos
                .iter()
                .zip(&t.lock)
                .any(|(r, l)| r.align_marker.is_none() && r.aligned != *l)
        {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "the operation ended with a checkout not brought to the lock".into(),
                recovery: None,
            });
        }
        if let Some(p) = t.proc {
            if let Some(c) = p.call {
                if c.pc != CallPc::Hold && t.repos[p.r as usize].child {
                    v.push(Violation {
                        kind: "RACE",
                        key: "a call writes beside the git a killed rwv left running".into(),
                        recovery: None,
                    });
                }
            }
        }
        v
    }

    fn terminal(&self, kind: &str) -> bool {
        kind != "RECOVERY-FAILS"
    }

    fn recovery(&self, t: &S) -> Option<Result<usize, Violation>> {
        if !quiet(t) || loss(t) || t.wrong.is_some() || t.untruthful.is_some() {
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
        let repos: Vec<String> = s
            .repos
            .iter()
            .map(|r| {
                format!(
                    "{{branch {:?}{} git {:?} work {:?} pairs {:?} marker {:?} rec {:?} aligned {:?} {:?}{}{}{}{}{}}}",
                    r.branch.picks,
                    r.head
                        .as_ref()
                        .map_or(String::new(), |h| format!(" head {:?}", h.picks)),
                    r.git,
                    r.work,
                    r.pairs,
                    r.marker.map(|m| m.call),
                    r.rec,
                    r.aligned.picks,
                    r.align_marker,
                    if r.child { " git-left-running" } else { "" },
                    if r.lock { " index.lock" } else { "" },
                    if r.savepoint { " sp" } else { "" },
                    if r.aligned_torn { " aligned-torn" } else { "" },
                    if r.intent { " intent" } else { "" },
                )
            })
            .collect();
        format!(
            "core {:?} proj {:?}{} repos {} kept {:?} obl {:?} advice {:?}",
            s.core,
            s.proj,
            if s.relock_intent {
                " relock-intent"
            } else {
                ""
            },
            repos.join(" "),
            s.kept,
            s.obl,
            s.advice
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_explored_steps_are_exactly_each_tables_steps() {
        for op in [Op::Replay, Op::Merge, Op::Copy] {
            let run = steps_run(op);
            for o in [op.operation(), Operation::Resume, Operation::Restore] {
                for st in tables::steps(o) {
                    assert!(run.contains(&(o, st.name)), "{o:?} {}", st.name);
                }
            }
        }
    }
}
