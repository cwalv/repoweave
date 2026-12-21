//! The carry's writes: the whole-state restore point K naming the plan J, the
//! marker's phases, the files by `read-tree -m -u` on a private index, the
//! next-commit record in one locked write, the attach, the checkout record,
//! and the finish of a carry a kill or a failed step cut short.
//!
//! The marker, the checkout record and the processes that write the
//! checkout go through [`Frame`], which [`BracketFrame`] provides over the
//! checkout's bracket.

use super::{
    branch_in_use_elsewhere, branch_tip, classify, exists_exact, failed, git_path, nul_fields,
    plan, read_plan, run, run_status, tree_listing, Classified, ConflictKind, Entry, Held,
    IndexListing, Plan, Refusal, Rule, Standing, Version,
};
use crate::git::argv::GitCommand;
use crate::git::bracket::{Bracket, Intent, Marker, Standpoint};
use crate::vcs::{
    BackupSource, CommitId, Operation, Progress, RestorePointMark, StepFailed, VcsError,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

const SET_BACK: &str = "rwv: set back to the tip its files hold, from ";
const ATTACHED: &str = "rwv: carried the edits onto ";
const SCRATCH: &str = "rwv-carry";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::git) enum Phase {
    Planned,
    Writing { written: usize, planned: usize },
    Written,
    Attaching,
    MovingOn { stands: String, to: String },
    PuttingBack,
}

pub(in crate::git) use crate::git::backup::BackupRef;

/// One carry of a chain: what its report is built from once the chain ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::git) struct CarryDone {
    pub(in crate::git) backup: BackupRef,
    pub(in crate::git) plan: String,
    pub(in crate::git) finish_backup: Option<BackupRef>,
}

/// What a carry's marker names: its phase, the branch, the restore point K and
/// the plan J, and the finish restore point K2 once taken.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::git) struct CarryIntent {
    pub(in crate::git) phase: Phase,
    pub(in crate::git) branch: String,
    pub(in crate::git) backup: BackupRef,
    pub(in crate::git) plan: String,
    pub(in crate::git) finish_backup: Option<BackupRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::git) enum Stop {
    Done,
    ConflictsBeforeMovingOn { to: String },
    BranchGone,
    BranchElsewhere { dir: PathBuf },
    SetBack,
}

/// The checkout record: the stop or end of a chain of carries, and the
/// carries done. `at` is where HEAD stands detached while a stop waits;
/// `stop` is `None` only while a chain moves on under its marker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::git) struct Record {
    pub(in crate::git) stop: Option<Stop>,
    pub(in crate::git) branch: String,
    pub(in crate::git) at: String,
    pub(in crate::git) carries: Vec<CarryDone>,
}

/// The checkout's bracket, as the carry needs it.
pub(in crate::git) trait Frame {
    /// Publish the marker, or replace the one standing, durably.
    fn mark(&mut self, intent: &CarryIntent) -> Result<(), VcsError>;
    /// Record in the marker that a step failed; the marker stays.
    fn fail(&mut self, step: &StepFailed) -> Result<(), VcsError>;
    /// Whether this call finishes a carry a kill or a failed step cut short.
    fn recovering(&self) -> bool;
    fn unmark(&mut self) -> Result<(), VcsError>;
    fn record(&mut self, record: &Record) -> Result<(), VcsError>;
    /// Run a git process that writes the checkout, so that a reader sees it
    /// as the call's own while it runs.
    fn run_writer(&mut self, command: GitCommand) -> Result<Output, VcsError>;
}

/// [`Frame`] over the checkout's bracket, the checkout record a file beside
/// its marker.
pub(in crate::git) struct BracketFrame {
    bracket: Option<Bracket>,
    private_dir: PathBuf,
    start: Standpoint,
}

impl BracketFrame {
    pub(in crate::git) fn new(bracket: Bracket, private_dir: &Path, start: Standpoint) -> Self {
        Self {
            bracket: Some(bracket),
            private_dir: private_dir.to_path_buf(),
            start,
        }
    }

    fn bracket(&mut self) -> &mut Bracket {
        self.bracket
            .as_mut()
            .expect("the bracket is open until unmarked")
    }
}

impl Frame for BracketFrame {
    fn mark(&mut self, intent: &CarryIntent) -> Result<(), VcsError> {
        let progress = match intent.phase {
            Phase::Writing { written, planned } => Some(Progress {
                written: written as u32,
                planned: planned as u32,
            }),
            _ => None,
        };
        let carry = Intent::Carry(intent.clone());
        let bracket = self.bracket();
        if bracket.marker().is_some() {
            bracket.update(|m| {
                m.intent = carry;
                m.progress = progress;
            })
        } else {
            let mut marker = Marker::new(Operation::Carry, None, self.start.clone(), carry);
            marker.progress = progress;
            self.bracket().mark(marker)
        }
    }

    fn fail(&mut self, step: &StepFailed) -> Result<(), VcsError> {
        let step = step.clone();
        self.bracket().update(|m| m.failed = Some(step))
    }

    fn recovering(&self) -> bool {
        self.bracket
            .as_ref()
            .and_then(|b| b.marker())
            .is_some_and(|m| m.recovering.is_some())
    }

    fn unmark(&mut self) -> Result<(), VcsError> {
        match self.bracket.take() {
            Some(bracket) => bracket.unmark(),
            None => Ok(()),
        }
    }

    fn record(&mut self, record: &Record) -> Result<(), VcsError> {
        write_record(&self.private_dir, record)
    }

    fn run_writer(&mut self, command: GitCommand) -> Result<Output, VcsError> {
        self.bracket().run(command, None)
    }
}

pub(in crate::git) fn read_record(private_dir: &Path) -> Result<Option<Record>, VcsError> {
    use crate::git::checkout_record::{read, RecordBody, StoredHold};
    let Some(rec) = read(private_dir)? else {
        return Ok(None);
    };
    let RecordBody::Carry {
        branch,
        at,
        carries,
    } = rec.body
    else {
        return Ok(None);
    };
    let stop = rec.stop.map(|s| match s {
        StoredHold::ConflictsBeforeMovingOn { to } => Stop::ConflictsBeforeMovingOn {
            to: to.as_str().to_owned(),
        },
        StoredHold::BranchGone => Stop::BranchGone,
        StoredHold::BranchElsewhere(dir) => Stop::BranchElsewhere { dir },
        StoredHold::SetBack { .. } => Stop::SetBack,
    });
    Ok(Some(Record {
        stop,
        branch,
        at,
        carries,
    }))
}

fn write_record(private_dir: &Path, record: &Record) -> Result<(), VcsError> {
    use crate::git::checkout_record::{
        fresh_id, read, write, CheckoutRecord, RecordBody, StoredHold,
    };
    let id = match read(private_dir)? {
        Some(rec) if matches!(rec.body, RecordBody::Carry { .. }) => rec.id,
        _ => fresh_id(),
    };
    let stop = match &record.stop {
        None | Some(Stop::Done) => None,
        Some(Stop::ConflictsBeforeMovingOn { to }) => {
            Some(StoredHold::ConflictsBeforeMovingOn { to: commit(to)? })
        }
        Some(Stop::BranchGone) => Some(StoredHold::BranchGone),
        Some(Stop::BranchElsewhere { dir }) => Some(StoredHold::BranchElsewhere(dir.clone())),
        Some(Stop::SetBack) => Some(StoredHold::SetBack {
            branch: crate::vcs::RawRefName::new(record.branch.clone()),
        }),
    };
    write(
        private_dir,
        &CheckoutRecord {
            id,
            stop,
            body: RecordBody::Carry {
                branch: record.branch.clone(),
                at: record.at.clone(),
                carries: record.carries.clone(),
            },
        },
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::git) enum Kind {
    Planned(ConflictKind),
    ChangedAfterStop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::git) struct Conflict {
    pub(in crate::git) path: String,
    pub(in crate::git) kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::git) struct Kept {
    pub(in crate::git) path: String,
    pub(in crate::git) version: Version,
    pub(in crate::git) derived: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::git) struct Carried {
    pub(in crate::git) branch: String,
    pub(in crate::git) from: CommitId,
    pub(in crate::git) stands_on: CommitId,
    pub(in crate::git) conflicts: Vec<Conflict>,
    pub(in crate::git) kept_in_backup: Vec<Kept>,
    pub(in crate::git) backup: String,
    pub(in crate::git) finish_backup: Option<String>,
    pub(in crate::git) vcs_said: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::git) enum Ended {
    /// Attached to the branch; the record is `done` until the report is
    /// printed.
    Done(Vec<Carried>),
    Stopped {
        stop: Stop,
        carries: Vec<Carried>,
    },
    /// Planning refused; nothing was written.
    Refused(Refusal),
    Held(Vec<Held>),
    /// A step failed and the marker records it: the checkout reads
    /// interrupted until a finish runs.
    Failed(StepFailed),
    /// The VCS's own mark on the index stands.
    Busy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::git) enum Finished {
    Ended(Ended),
    /// Nothing of the carry was written; the verb plans again.
    NothingWritten,
    /// Nothing of the carry was written and the checkout stands detached:
    /// a set-back is recorded, which the same verb carries from.
    LeftSetBack,
    /// HEAD stands where no phase of this carry puts it.
    Moved,
    /// What the marker names is not in the store.
    NotInStore,
}

/// Where a carry starts: the commit the files stand on, and whether HEAD
/// stands detached there already (a set-back) or on the branch.
#[derive(Debug, Clone)]
pub(in crate::git) struct Start {
    pub(in crate::git) branch: String,
    pub(in crate::git) from: CommitId,
    pub(in crate::git) carries: Vec<CarryDone>,
}

/// Carry the edits standing in `checkout` onto the tip of `start.branch`,
/// chaining onto the branch's newer tip where it moves during the call.
pub(in crate::git) fn carry(
    frame: &mut dyn Frame,
    checkout: &Path,
    start: Start,
) -> Result<Ended, VcsError> {
    let mut carries = start.carries;
    let mut from = start.from;
    loop {
        let planned = loop {
            let planned = match plan(checkout, &start.branch, &from)? {
                Ok(planned) => planned,
                Err(refusal) => return Ok(Ended::Refused(refusal)),
            };
            if !planned.held.is_empty() {
                return Ok(Ended::Held(planned.held));
            }
            if let Some(kept) = keep_backup(checkout, &planned)? {
                break (planned, kept);
            }
        };
        let (planned, backup) = planned;
        crate::test_pause::point("carry-backup");
        let mut marker = CarryIntent {
            phase: Phase::Planned,
            branch: start.branch.clone(),
            backup: backup.clone(),
            plan: planned.plan.id.as_str().to_owned(),
            finish_backup: None,
        };
        frame.mark(&marker)?;
        crate::test_pause::point("carry-marked");
        if !head_detached_at(checkout, &from)? {
            if head_lock_stands(checkout)? {
                return fail(frame, Vec::new(), "HEAD.lock exists".into());
            }
            set_head(checkout, &from, &format!("{SET_BACK}{}", start.branch))?;
        }
        crate::test_pause::point("carry-set-back");
        match write_and_attach(frame, checkout, &planned.plan, &mut marker, &carries)? {
            Next::Ended(ended) => return Ok(ended),
            Next::MoveOn { done } => {
                carries.push(done);
                from = planned.plan.onto.clone();
            }
        }
    }
}

enum Next {
    Ended(Ended),
    MoveOn { done: CarryDone },
}

fn write_and_attach(
    frame: &mut dyn Frame,
    checkout: &Path,
    plan: &Plan,
    marker: &mut CarryIntent,
    carries: &[CarryDone],
) -> Result<Next, VcsError> {
    marker.phase = Phase::Writing {
        written: 0,
        planned: plan.paths.iter().filter(|p| p.has_file).count(),
    };
    frame.mark(marker)?;
    crate::test_pause::point("carry-writing");
    if let Some(ended) = files_and_index(frame, checkout, plan, marker)? {
        return Ok(Next::Ended(ended));
    }
    marker.phase = Phase::Written;
    frame.mark(marker)?;
    crate::test_pause::point("carry-written");
    attach(frame, checkout, plan, marker, carries)
}

/// C5, C5v and C6: the files still at their input, then the next-commit
/// record in one locked write.
fn files_and_index(
    frame: &mut dyn Frame,
    checkout: &Path,
    plan: &Plan,
    marker: &mut CarryIntent,
) -> Result<Option<Ended>, VcsError> {
    let finishing = frame.recovering();
    let scratch = CarryScratch::new(checkout, !finishing)?;
    let intent_to_add = intent_to_add(checkout, &marker.backup.name)?;
    let before = classify(checkout, plan, &intent_to_add)?;
    if let Err(step) = write_files(frame, checkout, &scratch, plan, &before, finishing)? {
        return fail(frame, step.paths, step.vcs_said).map(Some);
    }
    let Some(lock) = IndexLock::take(checkout)? else {
        frame.fail(&StepFailed {
            paths: Vec::new(),
            vcs_said: "index.lock exists".into(),
        })?;
        return Ok(Some(Ended::Busy));
    };
    let now = classify(checkout, plan, &intent_to_add)?;
    if now
        .iter()
        .any(|c| matches!(c.rule, Rule::ChangedAfterStop { .. }))
    {
        let k2 = finish_backup(checkout, plan)?;
        marker.finish_backup = Some(k2);
        frame.mark(marker)?;
    }
    write_index(&scratch, plan, &now, lock)?;
    scratch.remove();
    crate::test_pause::point("carry-index-written");
    Ok(None)
}

fn fail(frame: &mut dyn Frame, paths: Vec<String>, vcs_said: String) -> Result<Ended, VcsError> {
    let step = StepFailed { paths, vcs_said };
    frame.fail(&step)?;
    Ok(Ended::Failed(step))
}

/// C8a to C10 from HEAD detached at O or at N.
fn attach(
    frame: &mut dyn Frame,
    checkout: &Path,
    plan: &Plan,
    marker: &mut CarryIntent,
    carries: &[CarryDone],
) -> Result<Next, VcsError> {
    marker.phase = Phase::Attaching;
    frame.mark(marker)?;
    crate::test_pause::point("carry-attaching");
    let tip = branch_tip(checkout, &plan.branch)?;
    let elsewhere = branch_in_use_elsewhere(checkout, &plan.branch)?;
    if tip.as_ref() == Some(&plan.onto) && elsewhere.is_none() {
        if head_lock_stands(checkout)? {
            return fail(frame, Vec::new(), "HEAD.lock exists".into()).map(Next::Ended);
        }
        attach_head(checkout, &plan.branch)?;
        let tip = branch_tip(checkout, &plan.branch)?;
        let elsewhere = branch_in_use_elsewhere(checkout, &plan.branch)?;
        if tip.as_ref() == Some(&plan.onto)
            && elsewhere.is_none()
            && own_attach_entry(checkout, &plan.branch)?.as_ref() == Some(&plan.onto)
        {
            crate::test_pause::point("carry-attached");
            return end(frame, checkout, plan, marker, carries, Stop::Done).map(Next::Ended);
        }
        set_head(
            checkout,
            &plan.onto,
            "rwv: the branch moved during the attach",
        )?;
        return decide_detached(frame, checkout, plan, marker, carries, tip, elsewhere);
    }
    if !head_detached_at(checkout, &plan.onto)? {
        if head_lock_stands(checkout)? {
            return fail(frame, Vec::new(), "HEAD.lock exists".into()).map(Next::Ended);
        }
        set_head(checkout, &plan.onto, "rwv: the carried files stand on")?;
    }
    crate::test_pause::point("carry-attached");
    decide_detached(frame, checkout, plan, marker, carries, tip, elsewhere)
}

fn decide_detached(
    frame: &mut dyn Frame,
    checkout: &Path,
    plan: &Plan,
    marker: &mut CarryIntent,
    carries: &[CarryDone],
    tip: Option<CommitId>,
    elsewhere: Option<PathBuf>,
) -> Result<Next, VcsError> {
    let stop = match (tip, elsewhere) {
        (None, _) => Stop::BranchGone,
        (Some(_), Some(dir)) => Stop::BranchElsewhere { dir },
        (Some(to), None) if to == plan.onto => {
            return end(frame, checkout, plan, marker, carries, Stop::Done).map(Next::Ended)
        }
        (Some(to), None) if unresolved(checkout)? => Stop::ConflictsBeforeMovingOn {
            to: to.as_str().to_owned(),
        },
        (Some(to), None) => {
            let done = done_of(marker);
            let mut all = carries.to_vec();
            all.push(done.clone());
            frame.record(&Record {
                stop: None,
                branch: plan.branch.clone(),
                at: plan.onto.as_str().to_owned(),
                carries: all,
            })?;
            marker.phase = Phase::MovingOn {
                stands: plan.onto.as_str().to_owned(),
                to: to.as_str().to_owned(),
            };
            frame.mark(marker)?;
            return Ok(Next::MoveOn { done });
        }
    };
    end(frame, checkout, plan, marker, carries, stop).map(Next::Ended)
}

fn done_of(marker: &CarryIntent) -> CarryDone {
    CarryDone {
        backup: marker.backup.clone(),
        plan: marker.plan.clone(),
        finish_backup: marker.finish_backup.clone(),
    }
}

/// C9 and C10.
fn end(
    frame: &mut dyn Frame,
    checkout: &Path,
    plan: &Plan,
    marker: &CarryIntent,
    carries: &[CarryDone],
    stop: Stop,
) -> Result<Ended, VcsError> {
    let mut all = carries.to_vec();
    all.push(done_of(marker));
    frame.record(&Record {
        stop: Some(stop.clone()),
        branch: plan.branch.clone(),
        at: plan.onto.as_str().to_owned(),
        carries: all.clone(),
    })?;
    crate::test_pause::point("carry-result-recorded");
    frame.unmark()?;
    crate::test_pause::point("carry-unmarked");
    let carried = report(checkout, &all)?;
    Ok(match stop {
        Stop::Done => Ended::Done(carried),
        stop => Ended::Stopped {
            stop,
            carries: carried,
        },
    })
}

/// Finish the carry `marker` describes, which no live call holds.
pub(in crate::git) fn finish(
    frame: &mut dyn Frame,
    checkout: &Path,
    mut marker: CarryIntent,
    record: Option<Record>,
) -> Result<Finished, VcsError> {
    let Some(plan) = readable_plan(checkout, &marker)? else {
        return Ok(Finished::NotInStore);
    };
    let carries: Vec<CarryDone> = record
        .filter(|r| r.stop.is_none())
        .map(|r| r.carries)
        .unwrap_or_default();
    let head = Head::read(checkout)?;
    let at_from = head == Head::Detached(plan.from.clone());
    let at_onto = head == Head::Detached(plan.onto.clone());
    let attached = head == Head::On(plan.branch.clone());
    let next = match marker.phase.clone() {
        Phase::Planned if attached => {
            frame.unmark()?;
            return Ok(Finished::NothingWritten);
        }
        Phase::Planned if at_from => {
            return set_back_and_unmark(frame, &plan.branch, &plan.from, carries);
        }
        Phase::MovingOn { stands, .. } if head == Head::Detached(commit(&stands)?) => {
            return set_back_and_unmark(frame, &plan.branch, &commit(&stands)?, carries);
        }
        Phase::Writing { .. } if at_from => {
            write_and_attach(frame, checkout, &plan, &mut marker, &carries)?
        }
        Phase::Written if at_from => {
            if every_component_done(checkout, &plan, &marker)? {
                attach(frame, checkout, &plan, &mut marker, &carries)?
            } else {
                write_and_attach(frame, checkout, &plan, &mut marker, &carries)?
            }
        }
        Phase::Written
            if attached && branch_tip(checkout, &plan.branch)?.as_ref() == Some(&plan.onto) =>
        {
            if every_component_done(checkout, &plan, &marker)? {
                Next::Ended(end(frame, checkout, &plan, &marker, &carries, Stop::Done)?)
            } else {
                return Ok(Finished::Moved);
            }
        }
        Phase::Attaching if at_from || at_onto => {
            attach(frame, checkout, &plan, &mut marker, &carries)?
        }
        Phase::Attaching if attached => match own_attach_entry(checkout, &plan.branch)? {
            Some(value) if value != plan.onto => {
                set_head(
                    checkout,
                    &plan.onto,
                    "rwv: the branch moved during the attach",
                )?;
                let tip = branch_tip(checkout, &plan.branch)?;
                let elsewhere = branch_in_use_elsewhere(checkout, &plan.branch)?;
                decide_detached(
                    frame,
                    checkout,
                    &plan,
                    &mut marker,
                    &carries,
                    tip,
                    elsewhere,
                )?
            }
            _ => Next::Ended(end(frame, checkout, &plan, &marker, &carries, Stop::Done)?),
        },
        Phase::Writing { .. } | Phase::Written | Phase::Attaching if at_onto => {
            let tip = branch_tip(checkout, &plan.branch)?;
            let elsewhere = branch_in_use_elsewhere(checkout, &plan.branch)?;
            decide_detached(
                frame,
                checkout,
                &plan,
                &mut marker,
                &carries,
                tip,
                elsewhere,
            )?
        }
        Phase::Planned
        | Phase::Writing { .. }
        | Phase::Written
        | Phase::Attaching
        | Phase::MovingOn { .. }
        | Phase::PuttingBack => return Ok(Finished::Moved),
    };
    match next {
        Next::Ended(ended) => Ok(Finished::Ended(ended)),
        Next::MoveOn { done } => {
            let mut carries = carries;
            carries.push(done);
            carry(
                frame,
                checkout,
                Start {
                    branch: plan.branch.clone(),
                    from: plan.onto.clone(),
                    carries,
                },
            )
            .map(Finished::Ended)
        }
    }
}

/// Continue a carry stopped with a hold: attach from HEAD detached at the
/// tip it was carried onto, or move on.
pub(in crate::git) fn resume(
    frame: &mut dyn Frame,
    checkout: &Path,
    record: Record,
) -> Result<Ended, VcsError> {
    let Some(last) = record.carries.last().cloned() else {
        return Err(unreadable_record(checkout, "names no carry"));
    };
    let plan = read_plan(checkout, &commit(&last.plan)?)?;
    let mut marker = CarryIntent {
        phase: Phase::Attaching,
        branch: record.branch.clone(),
        backup: last.backup,
        plan: last.plan,
        finish_backup: last.finish_backup,
    };
    let before = &record.carries[..record.carries.len() - 1];
    match attach(frame, checkout, &plan, &mut marker, before)? {
        Next::Ended(ended) => Ok(ended),
        Next::MoveOn { done } => {
            let mut carries = before.to_vec();
            carries.push(done);
            carry(
                frame,
                checkout,
                Start {
                    branch: record.branch,
                    from: plan.onto,
                    carries,
                },
            )
        }
    }
}

fn set_back_and_unmark(
    frame: &mut dyn Frame,
    branch: &str,
    at: &CommitId,
    carries: Vec<CarryDone>,
) -> Result<Finished, VcsError> {
    frame.record(&Record {
        stop: Some(Stop::SetBack),
        branch: branch.to_owned(),
        at: at.as_str().to_owned(),
        carries,
    })?;
    frame.unmark()?;
    Ok(Finished::LeftSetBack)
}

fn readable_plan(checkout: &Path, marker: &CarryIntent) -> Result<Option<Plan>, VcsError> {
    let present = |name: &str| -> Result<bool, VcsError> {
        let spec = format!("{name}^{{commit}}");
        let (code, _, _) = run_status(checkout, &["cat-file", "-e", &spec], &[], None)?;
        Ok(code == Some(0))
    };
    let backup_tip = backup_ref_tip(checkout, &marker.backup.name)?;
    let backup_ok = match backup_tip {
        Some(tip) => present(tip.as_str())?,
        None => false,
    };
    if !backup_ok || !present(&marker.plan)? {
        return Ok(None);
    }
    let plan = match read_plan(checkout, &commit(&marker.plan)?) {
        Ok(plan) => plan,
        Err(_) => return Ok(None),
    };
    if !present(plan.work_snapshot.as_str())? {
        return Ok(None);
    }
    Ok(Some(plan))
}

fn every_component_done(
    checkout: &Path,
    plan: &Plan,
    marker: &CarryIntent,
) -> Result<bool, VcsError> {
    let intent_to_add = intent_to_add(checkout, &marker.backup.name)?;
    let classified = classify(checkout, plan, &intent_to_add)?;
    Ok(classified
        .iter()
        .zip(&plan.paths)
        .all(|(c, p)| match &c.rule {
            Rule::Resolved => true,
            Rule::Write => {
                let file_done = c.file != Some(Standing::AtInput) || p.before_file == p.file_target;
                let index_done = c.index != Standing::AtInput
                    || p.index_target.entries()
                        == p.before_index
                            .iter()
                            .map(|e| super::Staged {
                                stage: 0,
                                entry: e.clone(),
                            })
                            .collect::<Vec<_>>();
                file_done && index_done
            }
            Rule::ChangedAfterStop { .. } => {
                standing_stopped_carry_conflict(checkout, plan, &c.path).unwrap_or(false)
            }
        }))
}

fn standing_stopped_carry_conflict(
    checkout: &Path,
    plan: &Plan,
    path: &str,
) -> Result<bool, VcsError> {
    let index = IndexListing::read(checkout, &["ls-files", "-s", "-v", "-z"], &[])?;
    let entries = index.of(path);
    let planned = plan.paths.iter().find(|p| p.path == path);
    let unmerged = entries.iter().any(|e| e.stage != 0);
    let as_planned = planned.is_some_and(|p| {
        let staged: Vec<super::Staged> = entries
            .iter()
            .map(|e| super::Staged {
                stage: e.stage,
                entry: e.entry.clone(),
            })
            .collect();
        staged == p.index_target.entries()
    });
    Ok(unmerged && !as_planned)
}

// ---------------------------------------------------------------------------
// C1: the backup K
// ---------------------------------------------------------------------------

/// K and its ref, created only where absent; `None` where an object K
/// names was pruned before the ref anchored it, the ref then dropped.
fn keep_backup(checkout: &Path, planned: &super::Planned) -> Result<Option<BackupRef>, VcsError> {
    let plan = &planned.plan;
    if let Some(name) = kept_already(checkout, planned)? {
        return Ok(Some(name));
    }
    let (backup, kept) = crate::git::whole_state::keep_whole_state(
        checkout,
        &branch_source(&plan.branch),
        Some(RestorePointMark::Carry),
        Some(&plan.from),
        &planned.whole,
        crate::git::whole_state::Beside::Plan(&plan.id),
    )?;
    for object in [
        &kept.commit,
        &plan.id,
        &plan.work_snapshot,
        &plan.index_snapshot,
        &plan.onto,
    ] {
        let (code, _, _) = run_status(
            checkout,
            &["rev-list", "--objects", "--quiet", object.as_str()],
            &[],
            None,
        )?;
        if code != Some(0) {
            let refname = format!("{}/{}", crate::git::RwvRef::Backup.namespace(), backup.name);
            run(
                checkout,
                &["update-ref", "-d", &refname, kept.commit.as_str()],
                &[],
                None,
            )?;
            return Ok(None);
        }
    }
    Ok(Some(BackupRef {
        name: backup.name.as_str().to_owned(),
        commit: kept.commit.as_str().to_owned(),
    }))
}

/// The carry restore point a run cut short before its marker already kept of this
/// same plan and whole state.
fn kept_already(checkout: &Path, planned: &super::Planned) -> Result<Option<BackupRef>, VcsError> {
    let prefix = format!(
        "{}/{}/",
        crate::git::RwvRef::Backup.namespace(),
        planned.plan.branch
    );
    let listed = run(
        checkout,
        &["for-each-ref", "--format=%(refname) %(objectname)", &prefix],
        &[],
        None,
    )?;
    for line in listed.lines() {
        let Some((refname, tip)) = line.split_once(' ') else {
            continue;
        };
        let name = &refname[crate::git::RwvRef::Backup.namespace().len() + 1..];
        if crate::git::backup::mark_of_name(&crate::vcs::BackupName::new(name))
            != Some(RestorePointMark::Carry)
        {
            continue;
        }
        let held = crate::git::whole_state::read(checkout, &commit(tip)?)?;
        let whole = &planned.whole;
        if held.plan.as_ref() == Some(&planned.plan.id)
            && held.files_at.as_ref() == Some(&planned.plan.from)
            && held.working == whole.working
            && held.next_commit == whole.next_commit
            && held.intent_to_add == whole.intent_to_add
        {
            return Ok(Some(BackupRef {
                name: name.to_owned(),
                commit: tip.to_owned(),
            }));
        }
    }
    Ok(None)
}

fn branch_source(branch: &str) -> BackupSource {
    BackupSource::Branch(crate::vcs::RawRefName::new(branch))
}

fn backup_ref_tip(checkout: &Path, name: &str) -> Result<Option<CommitId>, VcsError> {
    let spec = format!(
        "{}/{name}^{{commit}}",
        crate::git::RwvRef::Backup.namespace()
    );
    let (code, stdout, stderr) =
        run_status(checkout, &["rev-parse", "--verify", "-q", &spec], &[], None)?;
    match code {
        Some(0) => Ok(Some(commit(String::from_utf8_lossy(&stdout).trim())?)),
        Some(1) => Ok(None),
        _ => Err(failed(&["rev-parse"], checkout, stderr)),
    }
}

/// The intent-to-add entries K's next-commit record lists.
fn intent_to_add(checkout: &Path, backup: &str) -> Result<BTreeSet<String>, VcsError> {
    let Some(tip) = backup_ref_tip(checkout, backup)? else {
        return Ok(BTreeSet::new());
    };
    let Some(tree) = crate::git::whole_state::read(checkout, &tip)?.intent_to_add else {
        return Ok(BTreeSet::new());
    };
    Ok(tree_listing(checkout, &tree)?.into_keys().collect())
}

// ---------------------------------------------------------------------------
// C5 and C5v: the files
// ---------------------------------------------------------------------------

/// The carry's private files in the checkout's git dir, removed by the
/// call's last step; a fresh run removes what an earlier one left.
struct CarryScratch {
    checkout: PathBuf,
    dir: PathBuf,
    hooks: PathBuf,
}

impl CarryScratch {
    fn new(checkout: &Path, fresh: bool) -> Result<Self, VcsError> {
        let dir = git_path(checkout, SCRATCH)?;
        let io = |e: std::io::Error| VcsError::io(format!("preparing {}", dir.display()), e);
        if fresh {
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(io(e)),
            }
        }
        let hooks = dir.join("hooks");
        std::fs::create_dir_all(&hooks).map_err(io)?;
        Ok(Self {
            checkout: checkout.to_path_buf(),
            dir,
            hooks,
        })
    }

    /// A name no earlier attempt used, so a lock a killed git left beside an
    /// earlier private index blocks nothing.
    fn fresh(&self, name: &str) -> PathBuf {
        let mut n = 0u32;
        loop {
            let path = self.dir.join(format!("{name}-{}-{n}", std::process::id()));
            if !path.exists() && !path.with_extension("lock").exists() {
                return path;
            }
            n += 1;
        }
    }

    fn command(&self, index: &Path, config: &[String], args: &[&str]) -> GitCommand {
        let mut words = vec![
            "-c".to_owned(),
            "core.splitIndex=false".to_owned(),
            "-c".to_owned(),
            "submodule.recurse=false".to_owned(),
            "-c".to_owned(),
            format!("core.hooksPath={}", self.hooks.display()),
        ];
        for c in config {
            words.extend(["-c".to_owned(), c.clone()]);
        }
        words.extend(args.iter().map(|a| (*a).to_owned()));
        let mut command = crate::git::git_command();
        command
            .args(words)
            .current_dir(&self.checkout)
            .env("GIT_INDEX_FILE", &index.display().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn run(&self, index: &Path, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, VcsError> {
        let mut command = self.command(index, &[], args);
        if input.is_some() {
            command.stdin(Stdio::piped());
        }
        let spawn_failed = |e| VcsError::io(format!("failed to spawn git {args:?}"), e);
        let mut child = command.spawn().map_err(spawn_failed)?;
        if let (Some(mut stdin), Some(input)) = (child.stdin.take(), input) {
            stdin.write_all(input).map_err(spawn_failed)?;
        }
        let output = child.wait_with_output().map_err(spawn_failed)?;
        if !output.status.success() {
            return Err(failed(
                args,
                &self.checkout,
                String::from_utf8_lossy(&output.stderr).into_owned(),
            ));
        }
        Ok(output.stdout)
    }

    fn remove(self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// `read-tree -m -u` from the snapshot of the files to the planned files,
/// on a private index built from the snapshot. In a finish, every file not
/// at its input stands in both trees as it is now, so git writes only the
/// files still at their input. A first run's compare refuses the whole
/// write where a file it would write changed since the snapshot.
fn write_files(
    frame: &mut dyn Frame,
    checkout: &Path,
    scratch: &CarryScratch,
    plan: &Plan,
    classified: &[Classified],
    finishing: bool,
) -> Result<Result<(), StepFailed>, VcsError> {
    let standing = if finishing {
        files_standing(checkout, scratch, plan, classified)?
    } else {
        Vec::new()
    };
    let from_tree = tree_with(
        scratch,
        &format!("{}^{{tree}}", plan.work_snapshot.as_str()),
        &standing,
    )?;
    let to_tree = tree_with(scratch, &format!("{}:work", plan.id.as_str()), &standing)?;
    let index = scratch.fresh("files");
    scratch.run(&index, &["read-tree", &from_tree], None)?;
    let _ = scratch.run(&index, &["update-index", "-q", "--refresh"], None);
    let command = scratch.command(
        &index,
        &test_pause_per_file(),
        &["read-tree", "-m", "-u", &from_tree, &to_tree],
    );
    let output = frame.run_writer(command)?;
    let not_at_target = |checkout: &Path| -> Result<Vec<String>, VcsError> {
        let now = classify(checkout, plan, &BTreeSet::new())?;
        Ok(now
            .iter()
            .filter(|c| c.file.is_some_and(|f| f != Standing::AtTarget))
            .zip(&plan.paths)
            .filter(|(_, p)| p.before_file != p.file_target)
            .map(|(c, _)| c.path.clone())
            .collect())
    };
    if !output.status.success() {
        return Ok(Err(StepFailed {
            paths: not_at_target(checkout)?,
            vcs_said: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        }));
    }
    let lingering: Vec<String> = plan
        .paths
        .iter()
        .filter(|p| p.has_file && p.file_target.is_none() && file_stands(checkout, &p.path))
        .filter(|p| !standing.iter().any(|(path, _)| *path == p.path))
        .map(|p| p.path.clone())
        .collect();
    if !lingering.is_empty() {
        return Ok(Err(StepFailed {
            paths: lingering,
            vcs_said: String::new(),
        }));
    }
    Ok(Ok(()))
}

/// Whether something other than a directory stands at `path` by exact
/// name: a directory there is one a target needs for its own files.
fn file_stands(checkout: &Path, path: &str) -> bool {
    exists_exact(checkout, path) && !super::on_disk(checkout, path).is_dir()
}

/// Every planned file not at its input, as it stands now: hashed into the
/// store, or `None` where no file of that exact name stands.
fn files_standing(
    checkout: &Path,
    scratch: &CarryScratch,
    plan: &Plan,
    classified: &[Classified],
) -> Result<Vec<(String, Option<Entry>)>, VcsError> {
    let mut out = Vec::new();
    for (c, p) in classified.iter().zip(&plan.paths) {
        if !p.has_file || c.file == Some(Standing::AtInput) && matches!(c.rule, Rule::Write) {
            continue;
        }
        if !exists_exact(checkout, &p.path) {
            out.push((p.path.clone(), None));
            continue;
        }
        let index = scratch.fresh("hash");
        scratch.run(
            &index,
            &[
                "--literal-pathspecs",
                "add",
                "-f",
                "--sparse",
                "--",
                &p.path,
            ],
            None,
        )?;
        let listing = IndexListing::read(
            checkout,
            &["ls-files", "-s", "-v", "-z"],
            &[("GIT_INDEX_FILE", &index.display().to_string())],
        )?;
        let entry = listing
            .of(&p.path)
            .into_iter()
            .find(|e| e.stage == 0)
            .map(|e| e.entry.clone());
        out.push((p.path.clone(), entry));
    }
    Ok(out)
}

fn tree_with(
    scratch: &CarryScratch,
    tree: &str,
    standing: &[(String, Option<Entry>)],
) -> Result<String, VcsError> {
    if standing.is_empty() {
        let resolved = scratch.run(
            &scratch.fresh("resolve"),
            &["rev-parse", "--verify", tree],
            None,
        )?;
        return Ok(String::from_utf8_lossy(&resolved).trim().to_owned());
    }
    let index = scratch.fresh("tree");
    scratch.run(&index, &["read-tree", tree], None)?;
    let zero = "0".repeat(40);
    let mut info = Vec::new();
    for (path, entry) in standing {
        let line = match entry {
            Some(e) => format!("{} {}\t{path}", e.mode, e.oid),
            None => format!("0 {zero}\t{path}"),
        };
        info.extend_from_slice(line.as_bytes());
        info.push(0);
    }
    scratch.run(&index, &["update-index", "-z", "--index-info"], Some(&info))?;
    let tree = scratch.run(&index, &["write-tree"], None)?;
    Ok(String::from_utf8_lossy(&tree).trim().to_owned())
}

/// Under an armed `carry-file-<k>` point, the configuration that makes this
/// binary C5's smudge filter, so the write pauses at its k-th file.
#[cfg(feature = "test-pause")]
fn test_pause_per_file() -> Vec<String> {
    let armed = std::env::var("RWV_TEST_PAUSE")
        .ok()
        .is_some_and(|v| v.starts_with("carry-file-"));
    let Some(exe) = armed.then(std::env::current_exe).and_then(Result::ok) else {
        return Vec::new();
    };
    let counter = std::env::temp_dir().join(format!("rwv-carry-file-{}", std::process::id()));
    let _ = std::fs::remove_file(&counter);
    let attributes = counter.with_extension("attributes");
    if std::fs::write(&attributes, "* filter=rwv-test-pause\n").is_err() {
        return Vec::new();
    }
    vec![
        format!("core.attributesFile={}", attributes.display()),
        format!(
            "filter.rwv-test-pause.smudge=env {TEST_PAUSE_FILTER_COUNTER}='{}' '{}'",
            counter.display(),
            exe.display()
        ),
    ]
}

#[cfg(not(feature = "test-pause"))]
fn test_pause_per_file() -> Vec<String> {
    Vec::new()
}

/// Set for the test-only smudge filter the binary becomes when C5 is armed
/// to pause at a file: the file counting the files written.
#[cfg(feature = "test-pause")]
pub(crate) const TEST_PAUSE_FILTER_COUNTER: &str = "RWV_TEST_CARRY_FILE_COUNTER";

/// The binary run as C5's test-only smudge filter: passes the content
/// through, and pauses at the file whose ordinal the armed point names.
#[cfg(feature = "test-pause")]
pub(crate) fn test_pause_filter(counter: &Path) -> std::io::Result<()> {
    let k = std::fs::read_to_string(counter)
        .ok()
        .and_then(|t| t.trim().parse::<u32>().ok())
        .unwrap_or(0)
        + 1;
    std::fs::write(counter, k.to_string())?;
    crate::test_pause::point(&format!("carry-file-{k}"));
    let mut content = Vec::new();
    std::io::Read::read_to_end(&mut std::io::stdin().lock(), &mut content)?;
    crate::stdout::write_bytes(&content)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// C6: the next-commit record, one locked write
// ---------------------------------------------------------------------------

/// The checkout's `index.lock`, created exclusively: while it stands no
/// git command writes the index.
struct IndexLock {
    path: PathBuf,
    index: PathBuf,
    file: Option<std::fs::File>,
}

impl IndexLock {
    fn take(checkout: &Path) -> Result<Option<Self>, VcsError> {
        let index = git_path(checkout, "index")?;
        let path = git_path(checkout, "index.lock")?;
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => Ok(Some(Self {
                path,
                index,
                file: Some(file),
            })),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
            Err(e) => Err(VcsError::io(format!("creating {}", path.display()), e)),
        }
    }

    /// A handle left open on the renamed file would keep, on Windows, every
    /// later writer from replacing the index.
    fn commit(mut self, built: &Path) -> Result<(), VcsError> {
        let path = self.path.clone();
        let io = |e: std::io::Error| VcsError::io(format!("writing {}", path.display()), e);
        let bytes = std::fs::read(built).map_err(io)?;
        let mut file = self
            .file
            .take()
            .expect("a lock holds its file until it commits");
        file.write_all(&bytes).map_err(io)?;
        crate::durable_file::sync_file(&file).map_err(io)?;
        drop(file);
        std::fs::rename(&self.path, &self.index).map_err(io)?;
        self.path = PathBuf::new();
        Ok(())
    }
}

impl Drop for IndexLock {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.path.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// K2: what C6 is about to replace, as a whole-state restore point taken under
/// its `index.lock`: the record with its stages, and the files as they
/// stand.
fn finish_backup(checkout: &Path, plan: &Plan) -> Result<BackupRef, VcsError> {
    let files_at = Head::read(checkout)?.commit(checkout)?;
    let now = crate::git::whole_state::snapshot(checkout, &[])?;
    let (backup, kept) = crate::git::whole_state::keep_whole_state(
        checkout,
        &branch_source(&plan.branch),
        Some(RestorePointMark::Carry),
        files_at.as_ref(),
        &now,
        crate::git::whole_state::Beside::Nothing,
    )?;
    Ok(BackupRef {
        name: backup.name.as_str().to_owned(),
        commit: kept.commit.as_str().to_owned(),
    })
}

fn write_index(
    scratch: &CarryScratch,
    plan: &Plan,
    classified: &[Classified],
    lock: IndexLock,
) -> Result<(), VcsError> {
    let built = scratch.fresh("index");
    match super::super::scratch::copy_index(&lock.index, &built) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(VcsError::io(format!("copying {}", lock.index.display()), e)),
    }
    let zero = "0".repeat(plan.from.as_str().len());
    let mut info = Vec::new();
    let mut skip = Vec::new();
    let mut no_skip = Vec::new();
    for (c, p) in classified.iter().zip(&plan.paths) {
        let lines: Vec<super::Staged> = match &c.rule {
            Rule::Resolved => continue,
            Rule::Write if c.index != Standing::AtInput => continue,
            Rule::Write => p.index_target.entries(),
            Rule::ChangedAfterStop {
                before,
                carried,
                standing,
            } => [(1u8, before), (2, carried), (3, standing)]
                .into_iter()
                .filter_map(|(stage, e)| e.clone().map(|entry| super::Staged { stage, entry }))
                .collect(),
        };
        info.extend_from_slice(format!("0 {zero}\t{}", p.path).as_bytes());
        info.push(0);
        for s in &lines {
            info.extend_from_slice(
                format!("{} {} {}\t{}", s.entry.mode, s.entry.oid, s.stage, p.path).as_bytes(),
            );
            info.push(0);
        }
        if lines.iter().any(|s| s.stage == 0) {
            if p.expected_skip_worktree() {
                skip.push(p.path.as_str());
            } else {
                no_skip.push(p.path.as_str());
            }
        }
    }
    if !info.is_empty() {
        scratch.run(&built, &["update-index", "-z", "--index-info"], Some(&info))?;
    }
    for (flag, paths) in [("--skip-worktree", skip), ("--no-skip-worktree", no_skip)] {
        if !paths.is_empty() {
            let mut args = vec!["update-index", flag, "--"];
            args.extend(paths);
            scratch.run(&built, &args, None)?;
        }
    }
    let _ = scratch.run(&built, &["update-index", "-q", "--refresh"], None);
    lock.commit(&built)
}

// ---------------------------------------------------------------------------
// HEAD
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Head {
    On(String),
    Detached(CommitId),
    Unborn,
}

impl Head {
    fn read(checkout: &Path) -> Result<Self, VcsError> {
        let (code, stdout, _) = run_status(checkout, &["symbolic-ref", "-q", "HEAD"], &[], None)?;
        if code == Some(0) {
            let name = String::from_utf8_lossy(&stdout).trim().to_owned();
            return Ok(Head::On(
                name.strip_prefix("refs/heads/").unwrap_or(&name).to_owned(),
            ));
        }
        let (code, stdout, _) = run_status(
            checkout,
            &["rev-parse", "--verify", "-q", "HEAD^{commit}"],
            &[],
            None,
        )?;
        Ok(match code {
            Some(0) => Head::Detached(commit(String::from_utf8_lossy(&stdout).trim())?),
            _ => Head::Unborn,
        })
    }

    fn commit(&self, checkout: &Path) -> Result<Option<CommitId>, VcsError> {
        match self {
            Head::Detached(c) => Ok(Some(c.clone())),
            Head::On(branch) => branch_tip(checkout, branch),
            Head::Unborn => Ok(None),
        }
    }
}

fn head_detached_at(checkout: &Path, at: &CommitId) -> Result<bool, VcsError> {
    Ok(Head::read(checkout)? == Head::Detached(at.clone()))
}

fn head_lock_stands(checkout: &Path) -> Result<bool, VcsError> {
    Ok(git_path(checkout, "HEAD.lock")?.exists())
}

fn set_head(checkout: &Path, at: &CommitId, message: &str) -> Result<(), VcsError> {
    run(
        checkout,
        &[
            "update-ref",
            "--no-deref",
            "-m",
            message,
            "HEAD",
            at.as_str(),
        ],
        &[],
        None,
    )?;
    Ok(())
}

fn attach_head(checkout: &Path, branch: &str) -> Result<(), VcsError> {
    let message = format!("{ATTACHED}{branch}");
    let full = format!("refs/heads/{branch}");
    run(
        checkout,
        &["symbolic-ref", "-m", &message, "HEAD", &full],
        &[],
        None,
    )?;
    Ok(())
}

/// The value of rwv's newest attach entry onto `branch` in HEAD's log, read
/// by its message, never the newest entry.
fn own_attach_entry(checkout: &Path, branch: &str) -> Result<Option<CommitId>, VcsError> {
    let message = format!("{ATTACHED}{branch}");
    let (code, stdout, _) = run_status(
        checkout,
        &["log", "-g", "-z", "--format=%H%x01%gs", "HEAD"],
        &[],
        None,
    )?;
    if code != Some(0) {
        return Ok(None);
    }
    for entry in nul_fields(&stdout)? {
        if let Some((id, subject)) = entry.split_once('\u{1}') {
            if subject == message {
                return Ok(Some(commit(id.trim())?));
            }
        }
    }
    let recorded = run(
        checkout,
        &["config", "--get", "core.logAllRefUpdates"],
        &[],
        None,
    );
    if recorded.is_ok_and(|v| v.trim() == "false") {
        return Head::read(checkout)?.commit(checkout);
    }
    Ok(None)
}

pub(in crate::git) fn unresolved(checkout: &Path) -> Result<bool, VcsError> {
    let index = IndexListing::read(checkout, &["ls-files", "-s", "-v", "-z"], &[])?;
    Ok(!index.unresolved().is_empty())
}

fn commit(text: &str) -> Result<CommitId, VcsError> {
    CommitId::parse(text).map_err(|_| {
        VcsError::io(
            "reading a commit id the carry recorded",
            std::io::Error::new(std::io::ErrorKind::InvalidData, text.to_owned()),
        )
    })
}

fn unreadable_record(checkout: &Path, what: &str) -> VcsError {
    VcsError::io(
        format!(
            "reading the carry's checkout record in {}",
            checkout.display()
        ),
        std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_owned()),
    )
}

// ---------------------------------------------------------------------------
// The report
// ---------------------------------------------------------------------------

/// Each carry's report, built from its plan and what stands now: the
/// planned conflicts, the stopped-carry conflicts standing, and the
/// versions only its restore points keep.
pub(in crate::git) fn report(
    checkout: &Path,
    carries: &[CarryDone],
) -> Result<Vec<Carried>, VcsError> {
    let index = IndexListing::read(checkout, &["ls-files", "-s", "-v", "-z"], &[])?;
    let mut out = Vec::new();
    for done in carries {
        let plan = read_plan(checkout, &commit(&done.plan)?)?;
        let base = tree_listing(checkout, plan.from.as_str())?;
        let mut conflicts = Vec::new();
        let mut kept = Vec::new();
        for p in &plan.paths {
            for version in &p.kept_only_in_backup {
                kept.push(Kept {
                    path: p.path.clone(),
                    version: *version,
                    derived: p.derived,
                });
            }
            let entries = index.of(&p.path);
            let staged: Vec<super::Staged> = entries
                .iter()
                .map(|e| super::Staged {
                    stage: e.stage,
                    entry: e.entry.clone(),
                })
                .collect();
            let unmerged = staged.iter().any(|s| s.stage != 0);
            if unmerged && staged != p.index_target.entries() {
                conflicts.push(Conflict {
                    path: p.path.clone(),
                    kind: Kind::ChangedAfterStop,
                });
                let stage3 = staged.iter().find(|s| s.stage == 3).map(|s| &s.entry);
                let file = standing_file(checkout, &p.path)?;
                for (version, before) in [
                    (Version::NextCommit, &p.before_index),
                    (Version::Working, &p.before_file),
                ] {
                    let Some(before) = before else { continue };
                    let typed = base.get(&p.path) != Some(before);
                    if typed && stage3 != Some(before) && file.as_ref() != Some(before) {
                        kept.push(Kept {
                            path: p.path.clone(),
                            version,
                            derived: p.derived,
                        });
                    }
                }
            } else if let Some(kind) = &p.conflict {
                if unmerged {
                    conflicts.push(Conflict {
                        path: p.path.clone(),
                        kind: Kind::Planned(kind.clone()),
                    });
                }
            }
        }
        kept.sort_by(|a, b| (&a.path, a.version).cmp(&(&b.path, b.version)));
        kept.dedup();
        out.push(Carried {
            branch: plan.branch.clone(),
            from: plan.from.clone(),
            stands_on: plan.onto.clone(),
            conflicts,
            kept_in_backup: kept,
            backup: done.backup.name.clone(),
            finish_backup: done.finish_backup.as_ref().map(|k2| k2.name.clone()),
            vcs_said: plan.vcs_said.clone(),
        });
    }
    Ok(out)
}

fn standing_file(checkout: &Path, path: &str) -> Result<Option<Entry>, VcsError> {
    if !exists_exact(checkout, path) {
        return Ok(None);
    }
    let oid = run(
        checkout,
        &["hash-object", "--path", path, "--", path],
        &[],
        None,
    )?;
    let mode = tree_listing(checkout, "HEAD")
        .ok()
        .and_then(|t| t.get(path).map(|e| e.mode.clone()))
        .unwrap_or_else(|| "100644".to_owned());
    Ok(Some(Entry {
        mode,
        oid: oid.trim().to_owned(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        let (code, out, err) = run_status(dir, args, &[], None).expect("run git");
        assert_eq!(code, Some(0), "git {args:?} in {}: {err}", dir.display());
        String::from_utf8(out).unwrap().trim().to_owned()
    }

    struct Fx {
        _tmp: tempfile::TempDir,
        primary: PathBuf,
        c: PathBuf,
        o: CommitId,
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_committed_index_lock_leaves_no_handle_open_on_the_index() {
        let fx = fixture();
        let built = fx._tmp.path().join("built");
        std::fs::copy(git_path(&fx.c, "index").unwrap(), &built).unwrap();
        let index = crate::path_spelling::resolve(&git_path(&fx.c, "index").unwrap()).unwrap();

        IndexLock::take(&fx.c)
            .unwrap()
            .unwrap()
            .commit(&built)
            .unwrap();

        let open_on_index = std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .flatten()
            .filter_map(|fd| std::fs::read_link(fd.path()).ok())
            .filter(|target| target == &index)
            .count();
        assert_eq!(open_on_index, 0);
    }

    fn fixture() -> Fx {
        let tmp = crate::tempdir().unwrap();
        let primary = tmp.path().join("p");
        std::fs::create_dir(&primary).unwrap();
        git(&primary, &["init", "-q", "-b", "main"]);
        git(&primary, &["config", "user.email", "t@t"]);
        git(&primary, &["config", "user.name", "T"]);
        std::fs::write(primary.join("f1"), "a\nb\nc\nd\ne\n").unwrap();
        std::fs::write(primary.join("f2"), "two\n").unwrap();
        git(&primary, &["add", "-A"]);
        git(&primary, &["commit", "-qm", "O"]);
        git(&primary, &["branch", "B"]);
        let c = tmp.path().join("c");
        git(
            &primary,
            &["worktree", "add", "-q", c.to_str().unwrap(), "B"],
        );
        let o = commit(&git(&primary, &["rev-parse", "B"])).unwrap();
        Fx {
            _tmp: tmp,
            primary,
            c,
            o,
        }
    }

    impl Fx {
        /// Move B by a commit made in another worktree, so C's files stay at O.
        fn move_branch(&self, path: &str, content: Option<&str>) -> CommitId {
            let other = self._tmp.path().join(format!("m{}", rand_suffix()));
            let tip = git(&self.primary, &["rev-parse", "B"]);
            git(
                &self.primary,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "--detach",
                    other.to_str().unwrap(),
                    &tip,
                ],
            );
            match content {
                Some(text) => std::fs::write(other.join(path), text).unwrap(),
                None => {
                    git(&other, &["rm", "-q", path]);
                }
            }
            git(&other, &["add", "-A"]);
            git(&other, &["commit", "-qm", "move"]);
            let n = git(&other, &["rev-parse", "HEAD"]);
            git(&self.primary, &["update-ref", "refs/heads/B", &n]);
            git(
                &self.primary,
                &["worktree", "remove", "--force", other.to_str().unwrap()],
            );
            commit(&n).unwrap()
        }

        fn read(&self, path: &str) -> String {
            std::fs::read_to_string(self.c.join(path))
                .unwrap()
                .replace("\r\n", "\n")
        }

        fn write(&self, path: &str, text: &str) {
            std::fs::write(self.c.join(path), text).unwrap();
        }

        fn stages(&self, path: &str) -> Vec<String> {
            git(&self.c, &["ls-files", "-s", "--", path])
                .lines()
                .map(|l| l.split_whitespace().nth(2).unwrap().to_owned())
                .collect()
        }

        fn head(&self) -> String {
            let (code, out, _) =
                run_status(&self.c, &["symbolic-ref", "-q", "HEAD"], &[], None).unwrap();
            if code == Some(0) {
                return String::from_utf8(out).unwrap().trim().to_owned();
            }
            git(&self.c, &["rev-parse", "HEAD"])
        }

        fn start(&self) -> Start {
            Start {
                branch: "B".into(),
                from: self.o.clone(),
                carries: Vec::new(),
            }
        }
    }

    fn rand_suffix() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        N.fetch_add(1, Ordering::Relaxed)
    }

    /// A frame that keeps the marker and record in memory, and stops the call
    /// where a test kills it: at the phase `kill_at` names, before that
    /// phase is published.
    #[derive(Default)]
    struct TestFrame {
        marker: Option<CarryIntent>,
        failed: Option<StepFailed>,
        record: Option<Record>,
        recovering: bool,
        kill_at: Option<&'static str>,
        kill_at_record: bool,
        kill_at_files: bool,
        on_attaching: Option<Box<dyn FnMut()>>,
    }

    fn phase_name(p: &Phase) -> &'static str {
        match p {
            Phase::Planned => "planned",
            Phase::Writing { .. } => "writing",
            Phase::Written => "written",
            Phase::Attaching => "attaching",
            Phase::MovingOn { .. } => "moving-on",
            Phase::PuttingBack => "putting-back",
        }
    }

    fn killed() -> VcsError {
        VcsError::io("killed", std::io::Error::other("killed"))
    }

    impl Frame for TestFrame {
        fn mark(&mut self, intent: &CarryIntent) -> Result<(), VcsError> {
            if self.kill_at == Some(phase_name(&intent.phase)) {
                return Err(killed());
            }
            if intent.phase == Phase::Attaching {
                if let Some(f) = self.on_attaching.as_mut() {
                    f();
                }
            }
            self.marker = Some(intent.clone());
            Ok(())
        }
        fn fail(&mut self, step: &StepFailed) -> Result<(), VcsError> {
            self.failed = Some(step.clone());
            Ok(())
        }
        fn recovering(&self) -> bool {
            self.recovering
        }
        fn unmark(&mut self) -> Result<(), VcsError> {
            self.marker = None;
            Ok(())
        }
        fn record(&mut self, record: &Record) -> Result<(), VcsError> {
            if self.kill_at_record {
                return Err(killed());
            }
            self.record = Some(record.clone());
            Ok(())
        }
        fn run_writer(&mut self, mut command: GitCommand) -> Result<Output, VcsError> {
            if self.kill_at_files {
                return Err(killed());
            }
            command.output().map_err(|e| VcsError::io("git", e))
        }
    }

    fn resumed(frame: &TestFrame) -> TestFrame {
        TestFrame {
            record: frame.record.clone(),
            recovering: true,
            ..TestFrame::default()
        }
    }

    #[test]
    fn an_unstaged_edit_is_carried_onto_the_tip_and_the_checkout_attached() {
        let fx = fixture();
        let n = fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "a\nb\nc\nd\nE\n");
        let mut frame = TestFrame::default();
        let ended = carry(&mut frame, &fx.c, fx.start()).unwrap();
        let Ended::Done(carried) = ended else {
            panic!("{ended:?}")
        };
        assert_eq!(fx.read("f1"), "A\nb\nc\nd\nE\n");
        assert_eq!(fx.head(), "refs/heads/B");
        assert_eq!(
            git(&fx.c, &["rev-parse", ":f1"]),
            git(&fx.c, &["rev-parse", &format!("{}:f1", n.as_str())])
        );
        assert!(frame.marker.is_none());
        assert_eq!(frame.record.as_ref().unwrap().stop, Some(Stop::Done));
        assert_eq!(carried.len(), 1);
        assert!(carried[0].conflicts.is_empty());
        let k = &carried[0].backup;
        let parents = git(
            &fx.c,
            &[
                "rev-list",
                "--parents",
                "-n1",
                &format!("refs/rwv/backup/{k}"),
            ],
        );
        assert_eq!(
            parents.split_whitespace().count(),
            4,
            "K has O, the record and J"
        );
        assert!(k.starts_with("B/carry-"));
        assert!(!git_path(&fx.c, SCRATCH).unwrap().exists());
    }

    #[test]
    fn a_conflicting_edit_stands_as_three_stages_and_a_marker_file() {
        let fx = fixture();
        fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "MINE\nb\nc\nd\ne\n");
        let mut frame = TestFrame::default();
        let Ended::Done(carried) = carry(&mut frame, &fx.c, fx.start()).unwrap() else {
            panic!()
        };
        assert_eq!(fx.stages("f1"), ["1", "2", "3"]);
        assert!(fx.read("f1").contains("<<<<<<<"));
        assert_eq!(
            carried[0].conflicts,
            [Conflict {
                path: "f1".into(),
                kind: Kind::Planned(ConflictKind::Content)
            }]
        );
    }

    #[test]
    fn a_staged_edit_merging_clean_stays_staged() {
        let fx = fixture();
        fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "a\nb\nc\nd\nE\n");
        git(&fx.c, &["add", "f1"]);
        let mut frame = TestFrame::default();
        let Ended::Done(_) = carry(&mut frame, &fx.c, fx.start()).unwrap() else {
            panic!()
        };
        assert_eq!(fx.read("f1"), "A\nb\nc\nd\nE\n");
        assert_eq!(git(&fx.c, &["diff", "--cached", "--name-only"]), "f1");
        assert_eq!(git(&fx.c, &["diff", "--name-only"]), "");
    }

    #[test]
    fn a_kill_while_planned_and_attached_wrote_nothing() {
        let fx = fixture();
        fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "a\nb\nc\nd\nE\n");
        let mut frame = TestFrame::default();
        let first = frame.kill_at;
        assert!(first.is_none());
        frame.kill_at = Some("writing");
        let intent = {
            let mut probe = TestFrame {
                kill_at: Some("planned"),
                ..TestFrame::default()
            };
            assert!(carry(&mut probe, &fx.c, fx.start()).is_err());
            assert_eq!(fx.head(), "refs/heads/B");
            CarryIntent {
                phase: Phase::Planned,
                branch: "B".into(),
                backup: BackupRef {
                    name: list_backups(&fx)[0].clone(),
                    commit: git(
                        &fx.c,
                        &[
                            "rev-parse",
                            &format!("refs/rwv/backup/{}", list_backups(&fx)[0]),
                        ],
                    ),
                },
                plan: git(
                    &fx.c,
                    &[
                        "rev-parse",
                        &format!("refs/rwv/backup/{}^3", list_backups(&fx)[0]),
                    ],
                ),
                finish_backup: None,
            }
        };
        let mut again = TestFrame {
            recovering: true,
            ..TestFrame::default()
        };
        assert_eq!(
            finish(&mut again, &fx.c, intent, None).unwrap(),
            Finished::NothingWritten
        );
        assert_eq!(fx.read("f1"), "a\nb\nc\nd\nE\n");
    }

    fn list_backups(fx: &Fx) -> Vec<String> {
        git(
            &fx.c,
            &["for-each-ref", "--format=%(refname)", "refs/rwv/backup/"],
        )
        .lines()
        .map(|l| l.trim_start_matches("refs/rwv/backup/").to_owned())
        .collect()
    }

    #[test]
    fn a_kill_while_writing_is_finished_forward_and_an_edit_since_becomes_a_stopped_carry_conflict()
    {
        let fx = fixture();
        fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.move_branch("f2", Some("TWO\n"));
        fx.write("f1", "a\nb\nc\nd\nE\n");
        fx.write("f2", "two\nmine\n");
        let mut frame = TestFrame {
            kill_at: Some("written"),
            ..TestFrame::default()
        };
        assert!(carry(&mut frame, &fx.c, fx.start()).is_err());
        let intent = frame.marker.clone().unwrap();
        assert!(matches!(intent.phase, Phase::Writing { .. }));
        fx.write("f1", "operator after the kill\n");
        let mut finishing = resumed(&frame);
        finishing.marker = Some(intent.clone());
        let finished = finish(&mut finishing, &fx.c, intent, None).unwrap();
        let Finished::Ended(Ended::Done(carried)) = finished else {
            panic!("{finished:?}")
        };
        assert_eq!(fx.read("f1"), "operator after the kill\n");
        assert_eq!(fx.stages("f1"), ["1", "2", "3"]);
        assert!(carried[0]
            .conflicts
            .iter()
            .any(|c| c.path == "f1" && c.kind == Kind::ChangedAfterStop));
        assert!(carried[0].finish_backup.is_some(), "K2 is taken inside C6");
        assert_eq!(fx.head(), "refs/heads/B");
    }

    #[test]
    fn a_first_run_whose_file_changed_since_the_snapshot_fails_its_step_and_the_finish_keeps_the_edit(
    ) {
        let fx = fixture();
        fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "a\nb\nc\nd\nE\n");
        let planned = plan(&fx.c, "B", &fx.o).unwrap().unwrap();
        let backup = keep_backup(&fx.c, &planned).unwrap().unwrap();
        let mut marker = CarryIntent {
            phase: Phase::Planned,
            branch: "B".into(),
            backup,
            plan: planned.plan.id.as_str().into(),
            finish_backup: None,
        };
        set_head(&fx.c, &fx.o, "test").unwrap();
        fx.write("f1", "edited after the snapshot\n");
        let mut frame = TestFrame::default();
        let next = write_and_attach(&mut frame, &fx.c, &planned.plan, &mut marker, &[]).unwrap();
        assert!(matches!(next, Next::Ended(Ended::Failed(_))));
        assert!(frame.failed.is_some());
        assert_eq!(fx.read("f1"), "edited after the snapshot\n");
        let mut finishing = TestFrame {
            recovering: true,
            ..TestFrame::default()
        };
        let finished = finish(&mut finishing, &fx.c, frame.marker.unwrap(), None).unwrap();
        assert!(
            matches!(finished, Finished::Ended(Ended::Done(_))),
            "{finished:?}"
        );
        assert_eq!(fx.read("f1"), "edited after the snapshot\n");
        assert_eq!(fx.stages("f1"), ["1", "2", "3"]);
    }

    #[test]
    fn a_branch_moving_again_during_the_attach_is_carried_onto_in_the_same_call() {
        let fx = fixture();
        fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "a\nb\nc\nd\nE\n");
        let primary = fx.primary.clone();
        let tmp = fx._tmp.path().to_path_buf();
        let mut moved = false;
        let mut frame = TestFrame {
            on_attaching: Some(Box::new(move || {
                if moved {
                    return;
                }
                moved = true;
                let other = tmp.join("again");
                let tip = git(&primary, &["rev-parse", "B"]);
                git(
                    &primary,
                    &[
                        "worktree",
                        "add",
                        "-q",
                        "--detach",
                        other.to_str().unwrap(),
                        &tip,
                    ],
                );
                std::fs::write(other.join("f2"), "TWO\n").unwrap();
                git(&other, &["commit", "-qam", "again"]);
                let n2 = git(&other, &["rev-parse", "HEAD"]);
                git(&primary, &["update-ref", "refs/heads/B", &n2]);
            })),
            ..TestFrame::default()
        };
        let ended = carry(&mut frame, &fx.c, fx.start()).unwrap();
        let Ended::Done(carried) = ended else {
            panic!("{ended:?}")
        };
        assert_eq!(carried.len(), 2);
        assert_eq!(fx.read("f1"), "A\nb\nc\nd\nE\n");
        assert_eq!(fx.read("f2"), "TWO\n");
        assert_eq!(fx.head(), "refs/heads/B");
    }

    #[test]
    fn a_branch_deleted_before_the_attach_stops_detached_at_the_tip_and_resumes_once_recreated() {
        let fx = fixture();
        let n = fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "a\nb\nc\nd\nE\n");
        let primary = fx.primary.clone();
        let mut frame = TestFrame {
            on_attaching: Some(Box::new(move || {
                git(&primary, &["update-ref", "-d", "refs/heads/B"]);
            })),
            ..TestFrame::default()
        };
        let ended = carry(&mut frame, &fx.c, fx.start()).unwrap();
        assert!(
            matches!(
                ended,
                Ended::Stopped {
                    stop: Stop::BranchGone,
                    ..
                }
            ),
            "{ended:?}"
        );
        assert_eq!(fx.head(), n.as_str());
        git(&fx.primary, &["update-ref", "refs/heads/B", n.as_str()]);
        let mut again = TestFrame::default();
        let ended = resume(&mut again, &fx.c, frame.record.unwrap()).unwrap();
        assert!(matches!(ended, Ended::Done(_)), "{ended:?}");
        assert_eq!(fx.head(), "refs/heads/B");
        assert_eq!(fx.read("f1"), "A\nb\nc\nd\nE\n");
    }

    #[test]
    fn a_head_lock_left_by_a_killed_write_fails_the_set_back() {
        let fx = fixture();
        fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "a\nb\nc\nd\nE\n");
        std::fs::write(git_path(&fx.c, "HEAD.lock").unwrap(), "").unwrap();
        let mut frame = TestFrame::default();
        let ended = carry(&mut frame, &fx.c, fx.start()).unwrap();
        assert!(matches!(ended, Ended::Failed(_)), "{ended:?}");
        assert!(frame.marker.is_some(), "the marker stays");
        assert_eq!(fx.read("f1"), "a\nb\nc\nd\nE\n");
    }

    #[test]
    fn a_kill_before_the_file_writes_is_finished_onto_the_branch() {
        let fx = fixture();
        fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "a\nb\nc\nd\nE\n");
        let mut frame = TestFrame {
            kill_at_files: true,
            ..TestFrame::default()
        };
        assert!(carry(&mut frame, &fx.c, fx.start()).is_err());
        let intent = frame.marker.clone().unwrap();
        assert!(matches!(intent.phase, Phase::Writing { .. }));
        assert_eq!(fx.head(), fx.o.as_str());
        let mut finishing = resumed(&frame);
        let finished = finish(&mut finishing, &fx.c, intent, None).unwrap();
        assert!(
            matches!(finished, Finished::Ended(Ended::Done(_))),
            "{finished:?}"
        );
        assert_eq!(fx.head(), "refs/heads/B");
        assert_eq!(fx.read("f1"), "A\nb\nc\nd\nE\n");
    }

    fn carry_backups(fx: &Fx) -> Vec<String> {
        list_backups(fx)
            .into_iter()
            .filter(|b| b.contains("/carry-"))
            .collect()
    }

    #[test]
    fn a_rerun_over_the_same_state_keeps_the_backup_its_killed_run_kept() {
        let fx = fixture();
        fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "a\nb\nc\nd\nE\n");
        fx.write("untracked", "u\n");
        let mut frame = TestFrame {
            kill_at: Some("planned"),
            ..TestFrame::default()
        };
        assert!(carry(&mut frame, &fx.c, fx.start()).is_err());
        assert_eq!(carry_backups(&fx).len(), 1);
        std::thread::sleep(std::time::Duration::from_millis(1100));

        let mut again = TestFrame::default();
        assert!(matches!(
            carry(&mut again, &fx.c, fx.start()).unwrap(),
            Ended::Done(_)
        ));
        assert_eq!(carry_backups(&fx).len(), 1, "{:?}", carry_backups(&fx));
    }

    #[test]
    fn a_rerun_over_a_changed_untracked_file_keeps_a_backup_of_its_own() {
        let fx = fixture();
        fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "a\nb\nc\nd\nE\n");
        fx.write("untracked", "u\n");
        let mut frame = TestFrame {
            kill_at: Some("planned"),
            ..TestFrame::default()
        };
        assert!(carry(&mut frame, &fx.c, fx.start()).is_err());
        fx.write("untracked", "changed since\n");

        let mut again = TestFrame::default();
        carry(&mut again, &fx.c, fx.start()).unwrap();
        assert_eq!(carry_backups(&fx).len(), 2, "{:?}", carry_backups(&fx));
    }

    #[test]
    fn a_kill_at_written_and_an_attach_by_the_operator_reads_as_done() {
        let fx = fixture();
        fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "a\nb\nc\nd\nE\n");
        let mut frame = TestFrame {
            kill_at: Some("attaching"),
            ..TestFrame::default()
        };
        assert!(carry(&mut frame, &fx.c, fx.start()).is_err());
        let intent = frame.marker.clone().unwrap();
        assert_eq!(intent.phase, Phase::Written);
        git(&fx.c, &["switch", "-q", "B"]);
        let mut finishing = resumed(&frame);
        let finished = finish(&mut finishing, &fx.c, intent, None).unwrap();
        assert!(
            matches!(finished, Finished::Ended(Ended::Done(_))),
            "{finished:?}"
        );
    }

    #[test]
    fn a_kill_before_the_set_back_was_recorded_leaves_a_set_back_to_carry_from() {
        let fx = fixture();
        fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "a\nb\nc\nd\nE\n");
        let mut frame = TestFrame {
            kill_at: Some("writing"),
            ..TestFrame::default()
        };
        assert!(carry(&mut frame, &fx.c, fx.start()).is_err());
        assert_eq!(fx.head(), fx.o.as_str());
        let intent = frame.marker.clone().unwrap();
        let mut finishing = resumed(&frame);
        let finished = finish(&mut finishing, &fx.c, intent, None).unwrap();
        assert_eq!(finished, Finished::LeftSetBack);
        let record = finishing.record.unwrap();
        assert_eq!(record.stop, Some(Stop::SetBack));
        let mut again = TestFrame::default();
        let ended = carry(
            &mut again,
            &fx.c,
            Start {
                branch: record.branch,
                from: commit(&record.at).unwrap(),
                carries: record.carries,
            },
        )
        .unwrap();
        assert!(matches!(ended, Ended::Done(_)), "{ended:?}");
        assert_eq!(fx.read("f1"), "A\nb\nc\nd\nE\n");
    }

    fn move_again(primary: &Path, tmp: &Path, path: &str, text: &str) {
        let other = tmp.join(format!("again{}", rand_suffix()));
        let tip = git(primary, &["rev-parse", "B"]);
        git(
            primary,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                other.to_str().unwrap(),
                &tip,
            ],
        );
        std::fs::write(other.join(path), text).unwrap();
        git(&other, &["commit", "-qam", "again"]);
        let n2 = git(&other, &["rev-parse", "HEAD"]);
        git(primary, &["update-ref", "refs/heads/B", &n2]);
    }

    #[test]
    fn conflicts_standing_when_the_branch_moves_again_stop_before_moving_on_and_resume_moves_on() {
        let fx = fixture();
        let n = fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "MINE\nb\nc\nd\ne\n");
        let (primary, tmp) = (fx.primary.clone(), fx._tmp.path().to_path_buf());
        let mut once = false;
        let mut frame = TestFrame {
            on_attaching: Some(Box::new(move || {
                if !once {
                    once = true;
                    move_again(&primary, &tmp, "f2", "TWO\n");
                }
            })),
            ..TestFrame::default()
        };
        let ended = carry(&mut frame, &fx.c, fx.start()).unwrap();
        assert!(
            matches!(
                &ended,
                Ended::Stopped {
                    stop: Stop::ConflictsBeforeMovingOn { .. },
                    ..
                }
            ),
            "{ended:?}"
        );
        assert_eq!(fx.head(), n.as_str());
        fx.write("f1", "resolved\nb\nc\nd\ne\n");
        git(&fx.c, &["add", "f1"]);
        let mut again = TestFrame::default();
        let ended = resume(&mut again, &fx.c, frame.record.unwrap()).unwrap();
        let Ended::Done(carried) = ended else {
            panic!("{ended:?}")
        };
        assert_eq!(carried.len(), 2);
        assert_eq!(fx.head(), "refs/heads/B");
        assert_eq!(fx.read("f2"), "TWO\n");
        assert_eq!(fx.read("f1"), "resolved\nb\nc\nd\ne\n");
    }

    #[test]
    fn a_branch_another_checkout_takes_before_the_attach_stops_naming_it() {
        let fx = fixture();
        fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "a\nb\nc\nd\nE\n");
        let primary = fx.primary.clone();
        let mut frame = TestFrame {
            on_attaching: Some(Box::new(move || {
                git(&primary, &["switch", "-q", "B"]);
            })),
            ..TestFrame::default()
        };
        let ended = carry(&mut frame, &fx.c, fx.start()).unwrap();
        let Ended::Stopped {
            stop: Stop::BranchElsewhere { dir },
            ..
        } = ended
        else {
            panic!("{ended:?}")
        };
        assert!(super::super::same_dir(&dir, &fx.primary), "{dir:?}");
        assert_ne!(
            fx.head(),
            "refs/heads/B",
            "two checkouts never stand on one branch"
        );
    }

    #[test]
    fn an_index_lock_standing_at_the_index_write_leaves_the_carry_interrupted_until_it_goes() {
        let fx = fixture();
        fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "a\nb\nc\nd\nE\n");
        let lock = git_path(&fx.c, "index.lock").unwrap();
        let planned = plan(&fx.c, "B", &fx.o).unwrap().unwrap();
        let backup = keep_backup(&fx.c, &planned).unwrap().unwrap();
        let mut marker = CarryIntent {
            phase: Phase::Planned,
            branch: "B".into(),
            backup,
            plan: planned.plan.id.as_str().into(),
            finish_backup: None,
        };
        set_head(&fx.c, &fx.o, "test").unwrap();
        let mut frame = TestFrame::default();
        let scratch = CarryScratch::new(&fx.c, true).unwrap();
        let before = classify(&fx.c, &planned.plan, &BTreeSet::new()).unwrap();
        write_files(&mut frame, &fx.c, &scratch, &planned.plan, &before, false)
            .unwrap()
            .unwrap();
        marker.phase = Phase::Writing {
            written: 1,
            planned: 1,
        };
        std::fs::write(&lock, "").unwrap();
        let mut frame = TestFrame {
            recovering: true,
            ..TestFrame::default()
        };
        let finished = finish(&mut frame, &fx.c, marker.clone(), None).unwrap();
        assert_eq!(finished, Finished::Ended(Ended::Busy));
        assert!(
            lock.exists(),
            "the VCS's own mark is the operator's to remove"
        );
        std::fs::remove_file(&lock).unwrap();
        let mut frame = TestFrame {
            recovering: true,
            ..TestFrame::default()
        };
        let finished = finish(&mut frame, &fx.c, marker, None).unwrap();
        assert!(
            matches!(finished, Finished::Ended(Ended::Done(_))),
            "{finished:?}"
        );
        assert_eq!(fx.read("f1"), "A\nb\nc\nd\nE\n");
    }

    #[test]
    fn a_kill_after_the_attach_is_finished_by_reading_its_own_attach_entry() {
        let fx = fixture();
        fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "a\nb\nc\nd\nE\n");
        let mut frame = TestFrame {
            kill_at_record: true,
            ..TestFrame::default()
        };
        assert!(carry(&mut frame, &fx.c, fx.start()).is_err());
        assert_eq!(fx.head(), "refs/heads/B");
        let intent = frame.marker.clone().unwrap();
        assert_eq!(intent.phase, Phase::Attaching);
        let mut finishing = TestFrame {
            recovering: true,
            ..TestFrame::default()
        };
        let finished = finish(&mut finishing, &fx.c, intent, None).unwrap();
        assert!(
            matches!(finished, Finished::Ended(Ended::Done(_))),
            "{finished:?}"
        );
        assert_eq!(finishing.record.unwrap().stop, Some(Stop::Done));
    }

    #[test]
    fn a_staged_version_differing_from_a_conflicting_file_is_reported_kept_only_in_the_backup() {
        let fx = fixture();
        fx.move_branch("f1", Some("A\nb\nc\nd\ne\n"));
        fx.write("f1", "STAGED\nb\nc\nd\ne\n");
        git(&fx.c, &["add", "f1"]);
        fx.write("f1", "WORKING\nb\nc\nd\ne\n");
        let mut frame = TestFrame::default();
        let Ended::Done(carried) = carry(&mut frame, &fx.c, fx.start()).unwrap() else {
            panic!()
        };
        assert_eq!(
            carried[0].kept_in_backup,
            [Kept {
                path: "f1".into(),
                version: Version::NextCommit,
                derived: false
            }]
        );
        let k = format!("refs/rwv/backup/{}", carried[0].backup);
        let staged = git(&fx.c, &["show", &format!("{k}^2:f1")]);
        assert!(staged.starts_with("STAGED"), "{staged}");
    }
}

#[cfg(test)]
mod model_link {
    use super::{Phase, Stop};
    use rwv_model::carry as model;

    fn model_phase(p: &Phase) -> model::Phase {
        match p {
            Phase::Planned => model::Phase::Planned,
            Phase::Writing { .. } => model::Phase::Writing,
            Phase::Written => model::Phase::Written,
            Phase::Attaching => model::Phase::Attaching,
            Phase::MovingOn { .. } => model::Phase::MovingOn,
            Phase::PuttingBack => model::Phase::PuttingBack,
        }
    }

    fn code_phase(p: model::Phase) -> Phase {
        match p {
            model::Phase::Planned => Phase::Planned,
            model::Phase::Writing => Phase::Writing {
                written: 0,
                planned: 0,
            },
            model::Phase::Written => Phase::Written,
            model::Phase::Attaching => Phase::Attaching,
            model::Phase::MovingOn => Phase::MovingOn {
                stands: String::new(),
                to: String::new(),
            },
            model::Phase::PuttingBack => Phase::PuttingBack,
        }
    }

    fn model_stop(s: &Stop) -> model::Stop {
        match s {
            Stop::Done => model::Stop::Done,
            Stop::ConflictsBeforeMovingOn { .. } => model::Stop::ConflictsBeforeMovingOn,
            Stop::BranchGone => model::Stop::BranchGone,
            Stop::BranchElsewhere { .. } => model::Stop::BranchElsewhere,
            Stop::SetBack => model::Stop::SetBack,
        }
    }

    fn code_stop(s: model::Stop) -> Stop {
        match s {
            model::Stop::Done => Stop::Done,
            model::Stop::ConflictsBeforeMovingOn => {
                Stop::ConflictsBeforeMovingOn { to: String::new() }
            }
            model::Stop::BranchGone => Stop::BranchGone,
            model::Stop::BranchElsewhere => Stop::BranchElsewhere {
                dir: Default::default(),
            },
            model::Stop::SetBack => Stop::SetBack,
        }
    }

    #[test]
    fn the_carrys_phases_and_stops_map_one_to_one_onto_the_models() {
        for p in [
            model::Phase::Planned,
            model::Phase::Writing,
            model::Phase::Written,
            model::Phase::Attaching,
            model::Phase::MovingOn,
            model::Phase::PuttingBack,
        ] {
            assert_eq!(model_phase(&code_phase(p)), p);
        }
        for s in [
            model::Stop::Done,
            model::Stop::ConflictsBeforeMovingOn,
            model::Stop::BranchGone,
            model::Stop::BranchElsewhere,
            model::Stop::SetBack,
        ] {
            assert_eq!(model_stop(&code_stop(s)), s);
        }
    }
}
