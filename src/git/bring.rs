//! `bring`, `commit` and `recover` on a git checkout, each under the kill
//! bracket.

use super::bracket::{Bracket, CheckoutHold, Intent, Marker, Standpoint};
use super::carry_plan::write::{self, BracketFrame};
use super::{path_standings, refresh_paths_if_left, GitVcs, Scratch};
use crate::vcs::{
    Annotation, BackupName, BackupSource, BackupWitness, BringPlan, BringTo, Brought, CheckoutView,
    CommitId, CommitWhat, Committed, EditKind, EditsOutcome, EditsPolicy, Effect, Held, HeldWhy,
    Holds, On, OnTheWay, OpRecord, Operation, Outcome, RawRefName, RecordKey, RecoverHow,
    Recovered, RefreshScope, RefreshWrite, Refusal, RestorePointMark, Standing, StoreId, VcsError,
    Why,
};
use crate::vcs::{BusyBy, Carried, Conflict, ConflictKind, Hold, KeptVersion, Version};
use crate::whose::moves;
use crate::whose::parts::ProjectFiles;
use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;

/// The directories a write in one checkout reads and writes.
#[derive(Debug, Clone, Copy)]
pub(super) struct At<'a> {
    pub(super) dir: &'a Path,
    pub(super) private_dir: &'a Path,
    pub(super) common_dir: &'a Path,
}

impl At<'_> {
    pub(super) fn view(&self) -> Result<CheckoutView, VcsError> {
        super::view::read(&super::view::Layout {
            dir: self.dir,
            private_dir: self.private_dir,
            common_dir: self.common_dir,
        })
    }

    fn store(&self) -> Result<StoreId, VcsError> {
        StoreId::of(self.common_dir)
    }
}

/// What git wrote to stderr, carried to the operator and never matched.
fn vcs_said(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn refused(dir: &Path, why: Why, now: Option<CheckoutView>) -> VcsError {
    VcsError::Refused {
        repo: dir.to_path_buf(),
        refusal: Box::new(Refusal {
            why,
            now: now.map(|v| crate::vcs::Now::Checkout(Box::new(v))),
            effect: None,
        }),
    }
}

pub(super) fn is_ancestor(dir: &Path, a: &CommitId, b: &CommitId) -> Result<bool, VcsError> {
    let out = super::git_command()
        .args(["merge-base", "--is-ancestor", a.as_str(), b.as_str()])
        .current_dir(dir)
        .output()
        .map_err(|e| VcsError::io("failed to spawn git merge-base".to_owned(), e))?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(VcsError::command_failed(
            vec!["merge-base".into(), "--is-ancestor".into()],
            dir,
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )),
    }
}

/// The paths whose entries differ between `a` and `b`.
/// The tree holding nothing, where the files of a branch with no commit yet
/// stand; read as a commit's tree is where a move from it starts.
fn empty_tree(dir: &Path) -> Result<CommitId, VcsError> {
    let name = GitVcs::run_with_stdin(["hash-object", "-t", "tree", "--stdin"], dir, b"")?;
    CommitId::parse(name.trim())
        .map_err(|_| VcsError::unreadable(dir, format!("hash-object named the empty tree {name}")))
}

fn changed_between(dir: &Path, a: &CommitId, b: &CommitId) -> Result<Vec<String>, VcsError> {
    if a == b {
        return Ok(Vec::new());
    }
    super::text_fields(
        &[
            "diff-tree",
            "-r",
            "-z",
            "--no-renames",
            "--name-only",
            a.as_str(),
            b.as_str(),
        ],
        dir,
    )
}

fn branch_tip(dir: &Path, branch: &RawRefName) -> Result<Option<CommitId>, VcsError> {
    Ok(GitVcs::run_or_absent(
        [
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}^{{commit}}"),
        ],
        dir,
        super::Absent::Revision,
    )?
    .and_then(|sha| CommitId::parse(sha.trim()).ok()))
}

/// The branch a checkout set back stands detached from, as its view shows
/// it.
fn set_back_of(seen: &CheckoutView) -> Option<RawRefName> {
    if !matches!(seen.on, On::Detached { .. }) || !set_back(seen) {
        return None;
    }
    seen.stopped.as_ref()?.moves_when_done.clone()
}

/// A checkout standing set back: the detached form of `Behind`, which a
/// bring to its branch's tip takes.
fn set_back(seen: &CheckoutView) -> bool {
    seen.stopped
        .as_ref()
        .is_some_and(|s| s.hold == Some(crate::vcs::Hold::SetBack))
}

/// Refuses a state no bring could start from.
fn startable(dir: &Path, seen: &CheckoutView) -> Result<(), VcsError> {
    if seen.interrupted.is_some() {
        return Err(refused(dir, Why::Interrupted, Some(seen.clone())));
    }
    if let Some(busy) = &seen.busy {
        return Err(refused(dir, Why::Busy(busy.by.clone()), Some(seen.clone())));
    }
    if seen.stopped.is_some() {
        return Err(refused(dir, Why::Stopped, Some(seen.clone())));
    }
    Ok(())
}

/// The edits standing on `paths`, each held for the reason its kind gives.
/// Of `writes`, those whose file or next-commit entry does not already hold
/// what `target` holds there; a conflicted or uncompared path always does
/// not.
fn still_to_write(
    dir: &Path,
    seen: &CheckoutView,
    target: &CommitId,
    writes: Vec<String>,
) -> Result<Vec<String>, VcsError> {
    if writes.is_empty() {
        return Ok(writes);
    }
    super::refresh_stat_data(dir);
    let in_files = super::changed_against(dir, target.as_str(), false)?;
    let in_record = super::changed_against(dir, target.as_str(), true)?;
    Ok(writes
        .into_iter()
        .filter(|path| {
            in_files.contains_key(path)
                || in_record.contains_key(path)
                || seen.edits.iter().any(|e| {
                    e.path == *path
                        && matches!(e.kind, EditKind::Unresolved(_) | EditKind::NotCompared(_))
                })
        })
        .collect())
}

fn edits_on(seen: &CheckoutView, paths: &[String]) -> Vec<Held> {
    seen.edits
        .iter()
        .filter(|e| paths.contains(&e.path))
        .map(|e| Held {
            path: e.path.clone(),
            why: match e.kind {
                EditKind::Unresolved(_) => HeldWhy::Unresolved,
                EditKind::NotCompared(_) => HeldWhy::NotCompared,
                EditKind::Untracked => HeldWhy::InTheWay,
                EditKind::Changed | EditKind::Added | EditKind::Removed => HeldWhy::EditedAndMoved,
            },
        })
        .collect()
}

/// [`moves::judged`] for git, which moves over no unmerged path. A repository
/// in the way is an error that names the way out.
fn on_the_way(
    dir: &Path,
    seen: &CheckoutView,
    commits: [&CommitId; 2],
    files: Option<&ProjectFiles>,
) -> Result<OnTheWay, VcsError> {
    let mut way = moves::judged(&GitVcs, dir, commits, !seen.edits.is_empty(), files)?;
    let by_a_repository = way.held.iter().filter(|h| h.why == HeldWhy::Repository);
    let by_a_repository: BTreeSet<String> = by_a_repository.map(|h| h.path.clone()).collect();
    if !by_a_repository.is_empty() {
        if let Some(found) = super::nested::repository_in_the_way(dir, &by_a_repository)? {
            return Err(found.into());
        }
    }
    let why = HeldWhy::Unresolved;
    let unmerged = std::mem::take(&mut way.unmerged).into_iter();
    way.held.extend(unmerged.map(|path| Held { path, why }));
    // What is to be taken out first can't be where it was removed.
    let is_there = |path: &String| dir.join(path).symlink_metadata().is_ok();
    let removed: Vec<String>;
    (way.rwvs, removed) = way.rwvs.into_iter().partition(is_there);
    let why = HeldWhy::EditedAndMoved;
    let removed = removed.into_iter();
    way.held.extend(removed.map(|path| Held { path, why }));
    way.held.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(way)
}

pub(super) fn in_the_way(
    at: At<'_>,
    seen: &CheckoutView,
    to: &CommitId,
    files: Option<&ProjectFiles>,
) -> Result<OnTheWay, VcsError> {
    let start = match seen.on.commit() {
        Some(commit) => commit.clone(),
        None => empty_tree(at.dir)?,
    };
    on_the_way(at.dir, seen, [&start, to], files)
}

/// The paths whose tracked content differs from the commit the checkout
/// stands on, untracked files apart.
fn tracked_differences(seen: &CheckoutView) -> Vec<String> {
    seen.edits
        .iter()
        .filter(|e| e.kind != EditKind::Untracked)
        .map(|e| e.path.clone())
        .collect()
}

fn plan_with(
    seen: &CheckoutView,
    to: BringTo,
    from: Option<CommitId>,
    target: Option<CommitId>,
    writes: Vec<String>,
    held: Vec<Held>,
) -> BringPlan {
    BringPlan {
        seen: seen.clone(),
        to,
        from,
        target,
        set_back: None,
        writes,
        held,
        same: Vec::new(),
    }
}

/// A move of the files from `start`, where they stand, to `target`.
fn plan_move(
    dir: &Path,
    seen: &CheckoutView,
    to: BringTo,
    start: CommitId,
    target: CommitId,
) -> Result<BringPlan, VcsError> {
    let writes = changed_between(dir, &start, &target)?;
    let way = on_the_way(dir, seen, [&start, &target], None)?;
    let mut plan = plan_with(seen, to, Some(start), Some(target), writes, way.held);
    plan.same = way.same;
    Ok(plan)
}

/// A `Behind` checkout's moved paths, classified against where its files
/// stood: the residue it writes, and what it holds.
fn classify_behind(dir: &Path, files_at: &CommitId) -> Result<(Vec<String>, Vec<Held>), VcsError> {
    let standings = path_standings(dir, Some(files_at))?;
    let partial_take = standings.iter().any(|s| s.moved && s.index == Holds::Head);
    let mut writes = Vec::new();
    let mut held = Vec::new();
    for s in &standings {
        if !s.moved || (s.index, s.file) == (Holds::Head, Holds::Head) {
            continue;
        }
        let why = match (s.index, s.file) {
            (Holds::LeftTip, Holds::Head) => None,
            (Holds::LeftTip, Holds::LeftTip) if partial_take => Some(HeldWhy::TakenInPart),
            (Holds::LeftTip, Holds::LeftTip) => None,
            _ if !s.compared => Some(HeldWhy::InTheWay),
            _ => Some(HeldWhy::EditedAndMoved),
        };
        match why {
            None => writes.push(s.path.clone()),
            Some(why) => held.push(Held {
                path: s.path.clone(),
                why,
            }),
        }
    }
    Ok((writes, held))
}

pub(super) fn plan(at: At<'_>, seen: &CheckoutView, to: BringTo) -> Result<BringPlan, VcsError> {
    let dir = at.dir;
    if let (BringTo::BranchTip { edits }, Some(branch)) = (&to, set_back_of(seen)) {
        let mut unstopped = seen.clone();
        unstopped.stopped = None;
        startable(dir, &unstopped)?;
        if *edits == EditsPolicy::Carry {
            return plan_carry(at, seen);
        }
        return plan_set_back(dir, seen, to.clone(), *edits, branch);
    }
    if let BringTo::BranchTip {
        edits: EditsPolicy::Carry,
    } = &to
    {
        startable(dir, seen)?;
        return plan_carry(at, seen);
    }
    startable(dir, seen)?;
    match &to {
        BringTo::Rewritten { to: target, key } => {
            let On::Branch { tip: Some(tip), .. } = &seen.on else {
                return Err(refused(dir, Why::Unsupported, Some(seen.clone())));
            };
            if !matches!(seen.standing, Standing::Current { .. }) {
                return Err(refused(dir, Why::Moved, Some(seen.clone())));
            }
            let named = matches!(
                record(at.common_dir, key)?.and_then(|r| r.done),
                Some(Outcome::Integrated { tip: ref t, .. }) if t == target
            );
            if !named {
                return Err(refused(dir, Why::Moved, Some(seen.clone())));
            }
            let writes = still_to_write(dir, seen, target, changed_between(dir, tip, target)?)?;
            let held = edits_on(seen, &writes);
            Ok(plan_with(
                seen,
                to.clone(),
                Some(tip.clone()),
                Some(target.clone()),
                writes,
                held,
            ))
        }
        BringTo::BranchTip { edits } => plan_branch_tip(dir, seen, to.clone(), *edits),
        BringTo::Advance {
            to: target,
            warrant,
        } => {
            let On::Branch { tip: Some(tip), .. } = &seen.on else {
                return Err(refused(dir, Why::Unsupported, Some(seen.clone())));
            };
            if !matches!(seen.standing, Standing::Current { .. }) {
                return Err(refused(dir, Why::Moved, Some(seen.clone())));
            }
            match warrant {
                crate::vcs::MoveWarrant::FastForward => {
                    if !is_ancestor(dir, tip, target)? {
                        return Err(refused(dir, Why::NotFastForward, Some(seen.clone())));
                    }
                }
                crate::vcs::MoveWarrant::Kept(kept) => {
                    let store = crate::vcs::StoreId::of(at.common_dir)?;
                    if kept.backup().tip.id() != tip || *kept.store() != store {
                        return Err(refused(dir, Why::Moved, Some(seen.clone())));
                    }
                }
                crate::vcs::MoveWarrant::Birth => {
                    return Err(refused(dir, Why::Unsupported, Some(seen.clone())));
                }
            }
            plan_move(dir, seen, to.clone(), tip.clone(), target.clone())
        }
        BringTo::Switch { branch, .. } => {
            let start = match &seen.on {
                On::Branch { tip: None, .. } => empty_tree(dir)?,
                on => on
                    .commit()
                    .cloned()
                    .ok_or_else(|| refused(dir, Why::Unsupported, Some(seen.clone())))?,
            };
            let target = match branch_tip(dir, branch.name())? {
                Some(tip) => tip,
                None => branch.start().id().clone(),
            };
            plan_move(dir, seen, to.clone(), start, target)
        }
        BringTo::Detach { at: target, .. } => {
            let start = seen
                .on
                .commit()
                .cloned()
                .ok_or_else(|| refused(dir, Why::Unsupported, Some(seen.clone())))?;
            plan_move(dir, seen, to.clone(), start, target.clone())
        }
        BringTo::TakeFilesAsEdits => {
            let On::Branch { tip: Some(tip), .. } = &seen.on else {
                return Err(refused(dir, Why::Unsupported, Some(seen.clone())));
            };
            match seen.standing {
                Standing::Current { recorded: false } | Standing::Unknown(_) => Ok(plan_with(
                    seen,
                    to.clone(),
                    Some(tip.clone()),
                    Some(tip.clone()),
                    Vec::new(),
                    Vec::new(),
                )),
                _ => Err(refused(dir, Why::Moved, Some(seen.clone()))),
            }
        }
    }
}

/// `BranchTip` from a set-back checkout: it stands detached where its files
/// are, so every difference is an edit, and the bring ends attached to
/// `branch`.
fn plan_set_back(
    dir: &Path,
    seen: &CheckoutView,
    to: BringTo,
    policy: EditsPolicy,
    branch: RawRefName,
) -> Result<BringPlan, VcsError> {
    let On::Detached { at: files_at } = &seen.on else {
        return Err(refused(dir, Why::Moved, Some(seen.clone())));
    };
    let Some(tip) = branch_tip(dir, &branch)? else {
        return Err(refused(dir, Why::Unsupported, Some(seen.clone())));
    };
    let mut plan = match policy {
        EditsPolicy::SetAside => {
            let differ = tracked_differences(seen);
            let held = set_aside_held(seen, &differ);
            plan_with(seen, to, Some(files_at.clone()), Some(tip), differ, held)
        }
        EditsPolicy::Refuse => plan_move(dir, seen, to, files_at.clone(), tip)?,
        EditsPolicy::Carry => return Err(refused(dir, Why::Unsupported, Some(seen.clone()))),
    };
    plan.set_back = Some(branch);
    Ok(plan)
}

fn plan_branch_tip(
    dir: &Path,
    seen: &CheckoutView,
    to: BringTo,
    policy: EditsPolicy,
) -> Result<BringPlan, VcsError> {
    let On::Branch { tip: Some(tip), .. } = &seen.on else {
        return Err(refused(dir, Why::Unsupported, Some(seen.clone())));
    };
    match (&seen.standing, policy) {
        (Standing::Current { .. }, _) => Ok(plan_with(
            seen,
            to,
            Some(tip.clone()),
            Some(tip.clone()),
            Vec::new(),
            Vec::new(),
        )),
        (Standing::Unknown(why), EditsPolicy::Refuse | EditsPolicy::Carry) => {
            Err(refused(dir, Why::StandingUnknown(*why), Some(seen.clone())))
        }
        (Standing::Unknown(_), EditsPolicy::SetAside) => {
            let differ = tracked_differences(seen);
            Ok(plan_with(
                seen,
                to,
                Some(tip.clone()),
                Some(tip.clone()),
                differ.clone(),
                set_aside_held(seen, &differ),
            ))
        }
        (Standing::Behind { files_at }, _) => {
            if !is_ancestor(dir, files_at, tip)? {
                if policy != EditsPolicy::SetAside {
                    return Err(refused(
                        dir,
                        Why::Rewritten {
                            files_at: files_at.clone(),
                            tip: tip.clone(),
                        },
                        Some(seen.clone()),
                    ));
                }
                let differ = tracked_differences(seen);
                return Ok(plan_with(
                    seen,
                    to,
                    Some(files_at.clone()),
                    Some(tip.clone()),
                    differ.clone(),
                    set_aside_held(seen, &differ),
                ));
            }
            let (writes, held) = classify_behind(dir, files_at)?;
            if policy == EditsPolicy::SetAside {
                let (out, kept): (Vec<Held>, Vec<Held>) = held
                    .into_iter()
                    .partition(|h| !matches!(h.why, HeldWhy::NotCompared | HeldWhy::InTheWay));
                return Ok(plan_with(
                    seen,
                    to,
                    Some(files_at.clone()),
                    Some(tip.clone()),
                    out.into_iter().map(|h| h.path).collect(),
                    kept,
                ));
            }
            Ok(plan_with(
                seen,
                to,
                Some(files_at.clone()),
                Some(tip.clone()),
                writes,
                held,
            ))
        }
    }
}

/// Under `SetAside` every tracked difference is taken out; only what stands
/// in the way of the move is held.
fn set_aside_held(seen: &CheckoutView, differ: &[String]) -> Vec<Held> {
    edits_on(seen, differ)
        .into_iter()
        .filter(|h| matches!(h.why, HeldWhy::NotCompared | HeldWhy::InTheWay))
        .collect()
}

fn same_plan(a: &BringPlan, b: &BringPlan) -> bool {
    a.from == b.from
        && a.target == b.target
        && a.writes == b.writes
        && a.held == b.held
        && a.same == b.same
}

fn stands_where_asked(plan: &BringPlan) -> bool {
    let files_stand_here =
        plan.seen.edits.is_empty() && matches!(plan.seen.standing, Standing::Current { .. });
    match &plan.to {
        BringTo::BranchTip { .. } | BringTo::Advance { .. } => true,
        BringTo::Detach { .. } => files_stand_here && matches!(plan.seen.on, On::Detached { .. }),
        BringTo::Switch { branch, .. } => {
            files_stand_here && plan.seen.on.branch() == Some(branch.name())
        }
        BringTo::Rewritten { .. } | BringTo::TakeFilesAsEdits => false,
    }
}

pub(super) fn bring(
    at: At<'_>,
    plan: BringPlan,
    key: Option<&RecordKey>,
) -> Result<Brought, VcsError> {
    let dir = at.dir;
    match &plan.to {
        BringTo::BranchTip {
            edits: EditsPolicy::Carry,
        } => return bring_carry(at, plan),
        BringTo::TakeFilesAsEdits => return take_files_as_edits(at, plan),
        BringTo::BranchTip {
            edits: EditsPolicy::SetAside,
        } => {}
        BringTo::BranchTip {
            edits: EditsPolicy::Refuse,
        }
        | BringTo::Advance { .. }
        | BringTo::Rewritten { .. }
        | BringTo::Switch { .. }
        | BringTo::Detach { .. } => {
            let blocking: Vec<Held> = plan.held.clone();
            if !blocking.is_empty() {
                return Err(refused(
                    dir,
                    Why::EditsHeld(blocking),
                    Some(plan.seen.clone()),
                ));
            }
        }
    }
    if let BringTo::BranchTip {
        edits: EditsPolicy::SetAside,
    } = &plan.to
    {
        if !plan.held.is_empty() {
            return Err(refused(
                dir,
                Why::EditsHeld(plan.held.clone()),
                Some(plan.seen.clone()),
            ));
        }
        return set_aside(at, plan, key);
    }
    if plan.from == plan.target && stands_where_asked(&plan) {
        let view = at.view()?;
        return Ok(Brought {
            view,
            effect: Effect::Many(Vec::new()),
            wrote: Vec::new(),
            edits: EditsOutcome::None,
        });
    }
    super::integrate::record_detached_finished_outside(dir, at.private_dir)?;
    let to = plan.to.clone();
    let (mut bracket, _now) = Bracket::open(
        dir,
        at.private_dir,
        &plan.seen,
        || at.view(),
        |seen, now| {
            seen.on == now.on
                && seen.standing == now.standing
                && plan_again(at, now, &to).is_some_and(|again| same_plan(&plan, &again))
        },
    )?;
    let (s, t) = (
        plan.from.clone().expect("a planned move has a start"),
        plan.target.clone().expect("a planned move has a target"),
    );
    let start = Standpoint::of(&plan.seen);
    let (operation, intent) = match &plan.to {
        BringTo::BranchTip { .. } if plan.set_back.is_some() => (
            Operation::Switch,
            Intent::Switch {
                branch: plan.set_back.clone().expect("a set-back names its branch"),
                tip: t.clone(),
                created: false,
            },
        ),
        BringTo::BranchTip { .. } => (
            Operation::BringUp,
            Intent::BringUp {
                files_at: s.clone(),
                tip: t.clone(),
                paths: plan.writes.clone(),
            },
        ),
        BringTo::Advance { .. } => (
            Operation::Advance,
            Intent::Advance {
                branch: plan
                    .seen
                    .on
                    .branch()
                    .cloned()
                    .expect("advance is on a branch"),
                from: s.clone(),
                to: t.clone(),
            },
        ),
        BringTo::Switch { branch, .. } => (
            Operation::Switch,
            Intent::Switch {
                branch: branch.name().clone(),
                tip: t.clone(),
                created: branch_tip(dir, branch.name())?.is_none(),
            },
        ),
        BringTo::Detach { at, .. } => (Operation::Detach, Intent::Detach { at: at.clone() }),
        BringTo::Rewritten { .. } => (
            Operation::Rewritten,
            Intent::Advance {
                branch: plan
                    .seen
                    .on
                    .branch()
                    .cloned()
                    .expect("a rewritten bring is on a branch"),
                from: s.clone(),
                to: t.clone(),
            },
        ),
        BringTo::TakeFilesAsEdits => unreachable!("handled above"),
    };
    let files = match operation {
        Operation::BringUp => residue_files(dir, &s, &plan.writes)?,
        _ => Vec::new(),
    };
    let created = match &intent {
        Intent::Switch {
            branch,
            created: true,
            ..
        } if plan.set_back.is_none() => Some(branch.clone()),
        _ => None,
    };
    bracket.mark(Marker::new(operation, key.cloned(), start, intent))?;
    if !plan.same.is_empty() {
        // Git leaves a new file alone where its index has it as the move brings it.
        record_entries(&mut bracket, t.as_str(), &plan.same)?;
    }
    match operation {
        Operation::BringUp => {
            crate::test_pause::point("bringup-marked");
            bring_up_steps(&mut bracket, &s, &t, &plan.writes, &files)?;
        }
        Operation::Advance => {
            crate::test_pause::point("advance-marked");
            match &plan.to {
                BringTo::Advance {
                    warrant: crate::vcs::MoveWarrant::Kept(_),
                    ..
                } => move_step(&mut bracket, &plan, &s, &t, "rwv: moved")?,
                _ => advance_step(&mut bracket, &plan, &t)?,
            }
            crate::test_pause::point("advance-moved");
        }
        Operation::Switch => {
            crate::test_pause::point("switch-marked");
            match &plan.set_back {
                Some(branch) => attach_step(&mut bracket, &plan, branch)?,
                None => switch_step(&mut bracket, &plan)?,
            }
            crate::test_pause::point("switch-moved");
        }
        Operation::Rewritten => {
            crate::test_pause::point("rewritten-marked");
            move_step(&mut bracket, &plan, &s, &t, "rwv: rewritten")?;
            crate::test_pause::point("rewritten-moved");
        }
        Operation::Detach => {
            crate::test_pause::point("detach-marked");
            switch_step(&mut bracket, &plan)?;
            crate::test_pause::point("detach-moved");
        }
        _ => unreachable!("a non-carry bring"),
    }
    if plan.set_back.is_some() {
        release_set_back(at)?;
    }
    let outcome = Outcome::Brought {
        stands_on: t.clone(),
        wrote: plan.writes.clone(),
        edits: EditsOutcome::None,
    };
    let left = plan.seen.on.branch().cloned();
    let mut brought = finish_call(
        at,
        bracket,
        recorded_under(operation, key),
        outcome,
        &plan.seen,
        plan.writes,
        &[],
    )?;
    if let Some(name) = created.filter(|name| left.as_ref() != Some(name)) {
        brought.effect = Effect::Many(vec![
            Effect::Branch {
                name,
                from: None,
                to: Some(t),
            },
            brought.effect,
        ]);
    }
    Ok(brought)
}

/// The key a finished bring records its outcome under: a rewrite of the tip
/// is a step of the integration keyed the same, whose record it leaves as
/// the integration's.
fn recorded_under(operation: Operation, key: Option<&RecordKey>) -> Option<&RecordKey> {
    key.filter(|_| operation != Operation::Rewritten)
}

/// Remove a set-back checkout's record once the bring that attaches it has.
fn release_set_back(at: At<'_>) -> Result<(), VcsError> {
    if let Some(record) = super::checkout_record::read(at.private_dir)? {
        if matches!(
            record.stop,
            Some(super::checkout_record::StoredHold::SetBack { .. })
        ) {
            super::checkout_record::release(at.private_dir, record.id)?;
        }
    }
    Ok(())
}

/// `git switch` from a detached HEAD onto `branch`, carrying every edit the
/// move does not touch; git refuses, writing nothing, where one is in the
/// way.
fn attach_step(
    bracket: &mut Bracket,
    plan: &BringPlan,
    branch: &RawRefName,
) -> Result<(), VcsError> {
    let ran = ["switch", "--no-guess", branch.as_str()];
    let out = bracket.git(ran)?;
    if out.status.success() {
        return Ok(());
    }
    undo_or_fail(bracket, plan, &ran, &out)
}

/// The files by the checking two-way form from `s` to `t`, then the branch
/// by compare-and-swap from `s`: a move of the tip that need not be a
/// fast-forward.
fn move_step(
    bracket: &mut Bracket,
    plan: &BringPlan,
    s: &CommitId,
    t: &CommitId,
    reflog: &str,
) -> Result<(), VcsError> {
    bracket.git(["update-index", "-q", "--refresh"])?;
    let ran = ["read-tree", "-m", "-u", s.as_str(), t.as_str()];
    let out = bracket.git(ran)?;
    if !out.status.success() {
        return undo_or_fail(bracket, plan, &ran, &out);
    }
    let branch = plan.seen.on.branch();
    let branch = branch.expect("a moved bring is on a branch");
    let out = bracket.git([
        "update-ref",
        "-m",
        reflog,
        &format!("refs/heads/{branch}"),
        t.as_str(),
        s.as_str(),
    ])?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        return Err(bracket_failed(bracket, Vec::new(), said));
    }
    append_standing(bracket, t, reflog)
}

fn plan_again(at: At<'_>, now: &CheckoutView, to: &BringTo) -> Option<BringPlan> {
    plan(at, now, to.clone()).ok()
}

/// R and U: the outcome under the key, the marker removed, the view after.
fn finish_call(
    at: At<'_>,
    bracket: Bracket,
    key: Option<&RecordKey>,
    outcome: Outcome,
    seen: &CheckoutView,
    wrote: Vec<String>,
    kept: &[BackupWitness],
) -> Result<Brought, VcsError> {
    if let Some(key) = key {
        write_record(at.dir, key, &outcome)?;
    }
    bracket.unmark()?;
    let view = at.view()?;
    let effect = Effect::Many(vec![effect_between(at.dir, seen, &view), kept_effect(kept)]);
    let edits = match outcome {
        Outcome::Brought { edits, .. } => edits,
        Outcome::Committed { .. } | Outcome::Integrated { .. } => EditsOutcome::None,
    };
    Ok(Brought {
        view,
        effect,
        wrote,
        edits,
    })
}

/// The store effect of a checkout moving from `before` to `after`: the
/// branch it moved, and the branch it holds.
pub(super) fn effect_between(dir: &Path, before: &CheckoutView, after: &CheckoutView) -> Effect {
    let mut effects = Vec::new();
    if let On::Branch { name, tip } = &after.on {
        let was = match &before.on {
            On::Branch { name: b, tip } if b == name => tip.clone(),
            _ => None,
        };
        if was != *tip && matches!(&before.on, On::Branch { name: b, .. } if b == name) {
            effects.push(Effect::Branch {
                name: name.clone(),
                from: was,
                to: tip.clone(),
            });
        }
    }
    if before.on.branch() != after.on.branch() {
        effects.push(Effect::Holds {
            dir: dir.to_path_buf(),
            branch: after.on.branch().cloned(),
        });
    }
    Effect::Many(effects)
}

/// U1 to U3 of a bring-up from `phase` on: the files of the planned paths,
/// their next-commit entries, then the appended standing.
/// Of a bring-up's `paths`, those whose file still holds the moved-from
/// tip `s`: the files its first write replaces.
fn residue_files(dir: &Path, s: &CommitId, paths: &[String]) -> Result<Vec<String>, VcsError> {
    let standings = path_standings(dir, Some(s))?;
    Ok(paths
        .iter()
        .filter(|p| {
            standings
                .iter()
                .any(|x| &x.path == *p && x.file == Holds::LeftTip)
        })
        .cloned()
        .collect())
}

fn bring_up_steps(
    bracket: &mut Bracket,
    s: &CommitId,
    t: &CommitId,
    paths: &[String],
    files: &[String],
) -> Result<(), VcsError> {
    let dir = bracket.dir().to_path_buf();
    let files = files.to_vec();
    if branch_tip_of_head(&dir).as_ref() != Some(t) {
        bracket.withdraw()?;
        return Err(refused(&dir, Why::Moved, None));
    }
    {
        let declined = match refresh_paths_if_left(&dir, s, t, &files, RefreshScope::FilesOnly)? {
            RefreshWrite::Written => None,
            RefreshWrite::Declined { vcs_said } => Some((Why::Moved, vcs_said)),
            RefreshWrite::Unresolved => Some((
                Why::EditsHeld(
                    files
                        .iter()
                        .map(|p| Held {
                            path: p.clone(),
                            why: HeldWhy::Unresolved,
                        })
                        .collect(),
                ),
                "unresolved conflicts".to_owned(),
            )),
        };
        if let Some((why, vcs_said)) = declined {
            let standings = path_standings(&dir, Some(s))?;
            let holding = |holds: Holds| -> Vec<&String> {
                files
                    .iter()
                    .filter(|p| standings.iter().any(|x| &x.path == *p && x.file == holds))
                    .collect()
            };
            bracket.withdraw()?;
            if why == Why::Moved && holding(Holds::LeftTip).len() == files.len() {
                return Err(VcsError::command_failed(
                    vec!["read-tree".to_owned(), "-m".to_owned(), "-u".to_owned()],
                    dir.clone(),
                    vcs_said,
                ));
            }
            return Err(refused(&dir, why, None));
        }
        bracket.reached(1)?;
        crate::test_pause::point("bringup-files");
    }
    {
        match refresh_paths_if_left(&dir, s, t, paths, RefreshScope::RecordOnly)? {
            RefreshWrite::Written => {}
            RefreshWrite::Declined { vcs_said } => {
                return Err(bracket_failed(bracket, paths.to_vec(), vcs_said))
            }
            RefreshWrite::Unresolved => {
                return Err(bracket_failed(
                    bracket,
                    paths.to_vec(),
                    "unresolved conflicts".into(),
                ))
            }
        }
        bracket.reached(2)?;
        crate::test_pause::point("bringup-index");
    }
    append_standing(bracket, t, "rwv: brought up")?;
    bracket.reached(3)?;
    crate::test_pause::point("bringup-recorded");
    Ok(())
}

/// A step failed without a kill: the marker records it, since the writes
/// before it cannot be undone in one write.
pub(super) fn bracket_failed(
    bracket: &mut Bracket,
    paths: Vec<String>,
    vcs_said: String,
) -> VcsError {
    let failed = crate::vcs::StepFailed { paths, vcs_said };
    let dir = bracket.dir().to_path_buf();
    match bracket.update(|m| m.failed = Some(failed)) {
        Ok(()) => refused(&dir, Why::Interrupted, None),
        Err(e) => e,
    }
}

/// The commit HEAD names now, through the branch it is on.
fn branch_tip_of_head(dir: &Path) -> Option<CommitId> {
    head_now(dir).1
}

/// An entry in HEAD's log at `t`, by an update whose old and new values are
/// both `t`: it moves nothing, and refuses where HEAD names anything else.
fn append_standing(bracket: &mut Bracket, t: &CommitId, message: &str) -> Result<(), VcsError> {
    let out = bracket.git([
        "update-ref",
        "--create-reflog",
        "-m",
        message,
        "HEAD",
        t.as_str(),
        t.as_str(),
    ])?;
    if !out.status.success() {
        let said = vcs_said(&out);
        return Err(bracket_failed(bracket, Vec::new(), said));
    }
    Ok(())
}

fn advance_step(bracket: &mut Bracket, plan: &BringPlan, t: &CommitId) -> Result<(), VcsError> {
    let out = bracket.git([
        "-c",
        "advice.diverging=false",
        "merge",
        "--ff-only",
        "--no-edit",
        t.as_str(),
    ])?;
    if out.status.success() {
        return Ok(());
    }
    undo_or_fail(bracket, plan, &["merge", "--ff-only", t.as_str()], &out)
}

/// After a failed VCS step: where nothing it was to write stands written,
/// unmark and refuse, in the VCS's words where all stands as it was planned;
/// otherwise the marker keeps the failure.
fn undo_or_fail(
    bracket: &mut Bracket,
    planned: &BringPlan,
    ran: &[&str],
    out: &std::process::Output,
) -> Result<(), VcsError> {
    let said = vcs_said(out);
    let marker = bracket.marker().cloned().expect("marked");
    let dir = bracket.dir().to_path_buf();
    let head = GitVcs::run_trimmed(["rev-parse", "--verify", "-q", "HEAD"], &dir)
        .ok()
        .and_then(|h| CommitId::parse(&h).ok());
    if head == marker.start.tip && !index_lock_held(&dir) {
        if let (Some(from), false) = (&planned.from, planned.same.is_empty()) {
            record_entries(bracket, from.as_str(), &planned.same)?;
        }
        bracket.withdraw()?;
        let checkout = super::handle::open(&dir)?;
        let again = checkout.plan_bring(&checkout.view()?, planned.to.clone())?;
        return Err(match same_plan(planned, &again) {
            true => VcsError::command_failed(
                ran.iter().map(|arg| (*arg).to_owned()).collect(),
                &dir,
                said,
            ),
            false => refused(&dir, Why::Moved, None),
        });
    }
    Err(bracket_failed(bracket, Vec::new(), said))
}

fn index_lock_held(dir: &Path) -> bool {
    super::carry_edits::index_lock(dir).is_ok_and(|l| l.is_some())
}

fn switch_step(bracket: &mut Bracket, plan: &BringPlan) -> Result<(), VcsError> {
    let out = match &plan.to {
        BringTo::Switch { branch, .. } => {
            let name = branch.name().as_str().to_owned();
            if branch_tip(bracket.dir(), branch.name())?.is_some() {
                bracket.git(["switch", "--no-guess", &name])?
            } else {
                let start = branch.start().id().as_str().to_owned();
                bracket.git(["switch", "--no-guess", "--no-track", "-c", &name, &start])?
            }
        }
        BringTo::Detach { at, .. } => bracket.git(["switch", "--detach", at.as_str()])?,
        _ => unreachable!("a switch or a detach"),
    };
    if out.status.success() {
        return Ok(());
    }
    let ran = match &plan.to {
        BringTo::Switch { branch, .. } => ["switch", branch.name().as_str()],
        _ => ["switch", "--detach"],
    };
    undo_or_fail(bracket, plan, &ran, &out)
}

fn take_files_as_edits(at: At<'_>, plan: BringPlan) -> Result<Brought, VcsError> {
    let dir = at.dir;
    let _hold = CheckoutHold::take(dir, at.private_dir)?;
    let now = at.view()?;
    if now.on != plan.seen.on {
        return Err(refused(dir, Why::Moved, Some(now)));
    }
    let clean = !now.edits.iter().any(|e| e.kind != EditKind::Untracked);
    let flagged = matches!(plan.seen.standing, Standing::Unknown(_));
    if !clean && !flagged {
        return Err(refused(dir, Why::Moved, Some(now)));
    }
    let t = plan.target.clone().expect("planned on a tip");
    crate::test_pause::point("take-files-held");
    GitVcs::run(
        [
            "update-ref",
            "--create-reflog",
            "-m",
            "rwv: recorded",
            "HEAD",
            t.as_str(),
            t.as_str(),
        ],
        dir,
    )?;
    let view = at.view()?;
    Ok(Brought {
        view,
        effect: Effect::Many(Vec::new()),
        wrote: Vec::new(),
        edits: EditsOutcome::None,
    })
}

/// S0, M, A1 to A3: a whole-state restore point, then each set-aside path taken
/// out where it still holds what the restore point recorded, then the move.
fn set_aside(at: At<'_>, plan: BringPlan, key: Option<&RecordKey>) -> Result<Brought, VcsError> {
    let dir = at.dir;
    let to = plan.to.clone();
    let (mut bracket, now) = Bracket::open(
        dir,
        at.private_dir,
        &plan.seen,
        || at.view(),
        |seen, now| {
            seen.on == now.on
                && seen.standing == now.standing
                && plan_again(at, now, &to).is_some_and(|again| same_plan(&plan, &again))
        },
    )?;
    let branch = match &plan.set_back {
        Some(branch) => branch.clone(),
        None => now
            .on
            .branch()
            .cloned()
            .expect("a set-aside is on a branch"),
    };
    let (s, t) = (
        plan.from.clone().expect("planned"),
        plan.target.clone().expect("planned"),
    );
    let move_from = match is_ancestor(dir, &s, &t)? {
        true => s.clone(),
        false => t.clone(),
    };
    out_of_its_way(dir, &move_from, &t, &plan.writes)?;
    let mut kept = Vec::new();
    if move_from != s && !reached_by_a_branch(dir, &s)? {
        kept.push(keep(at, &branch, &s, None)?);
    }
    let files_at = match (&plan.set_back, &now.standing) {
        (Some(_), _) => s.clone(),
        (None, Standing::Behind { files_at }) => files_at.clone(),
        (None, Standing::Current { .. } | Standing::Unknown(_)) => t.clone(),
    };
    let source = BackupSource::Branch(branch.clone());
    let now_state = super::whole_state::snapshot(dir, &[])?;
    let (entry, snapshot) = match super::whole_state::already_kept(
        dir,
        &source,
        RestorePointMark::SetAside,
        &files_at,
        &now_state,
    )? {
        Some(kept) => kept,
        None => {
            let (entry, whole) = super::whole_state::keep_whole_state(
                dir,
                &source,
                Some(RestorePointMark::SetAside),
                Some(&files_at),
                &now_state,
                super::whole_state::Beside::Nothing,
            )?;
            (entry, whole.commit)
        }
    };
    let backup = BackupWitness::written(at.store()?, entry);
    crate::test_pause::point("setaside-backup");
    bracket.mark(Marker::new(
        Operation::SetAside,
        key.cloned(),
        Standpoint::of(&plan.seen),
        Intent::SetAside {
            backup: super::backup::BackupRef::of(backup.backup()),
            paths: plan.writes.clone(),
            files_at: move_from.clone(),
            tip: t.clone(),
            set_back: plan.set_back.clone(),
        },
    ))?;
    crate::test_pause::point("setaside-marked");
    set_aside_steps(
        &mut bracket,
        &snapshot,
        &move_from,
        &t,
        &plan.writes,
        plan.set_back.as_ref(),
    )?;
    if plan.set_back.is_some() {
        release_set_back(at)?;
    }
    if key.is_none() {
        super::checkout_record::write(
            at.private_dir,
            &super::checkout_record::CheckoutRecord {
                id: super::checkout_record::fresh_id(),
                stop: None,
                body: super::checkout_record::RecordBody::SetAside {
                    backup: super::backup::BackupRef::of(backup.backup()),
                    stands_on: t.clone(),
                },
            },
        )?;
    }
    let outcome = Outcome::Brought {
        stands_on: t,
        wrote: plan.writes.clone(),
        edits: EditsOutcome::SetAside {
            backup: backup.backup().name.clone(),
        },
    };
    kept.push(backup);
    finish_call(at, bracket, key, outcome, &plan.seen, plan.writes, &kept)
}

/// Refuse a set-aside that takes the edits of `paths` out and moves from `s` to
/// `t` over a repository.
fn out_of_its_way(
    dir: &Path,
    s: &CommitId,
    t: &CommitId,
    paths: &[String],
) -> Result<(), VcsError> {
    let mut planned = changed_between(dir, s, t)?;
    planned.extend_from_slice(paths);
    let stands = index_entries(dir, &planned)?;
    let [at_s, at_t] = [s, t].map(|commit| entries_at(dir, commit.as_str(), &planned));
    let (at_s, at_t) = (at_s?, at_t?);
    let steps = [(&stands, &at_s), (&at_s, &at_t)];
    let written = planned.into_iter().filter(|path| {
        steps.iter().any(|(from, to)| {
            let (from, to) = (from.get(path), to.get(path));
            super::nested::writes_a_file(from.map(String::as_str), to.map(String::as_str))
        })
    });
    match super::nested::repository_in_the_way(dir, &written.collect())? {
        Some(repository) => Err(repository.into()),
        None => Ok(()),
    }
}

fn reached_by_a_branch(dir: &Path, c: &CommitId) -> Result<bool, VcsError> {
    let listing = GitVcs::run(
        [
            "for-each-ref",
            "--contains",
            c.as_str(),
            "--format=x",
            "refs/heads",
        ],
        dir,
    )?;
    Ok(!listing.trim().is_empty())
}

fn keep(
    at: At<'_>,
    branch: &RawRefName,
    tip: &CommitId,
    mark: Option<RestorePointMark>,
) -> Result<BackupWitness, VcsError> {
    let entry = GitVcs::write_backup_ref(
        at.dir,
        &BackupSource::Branch(branch.clone()),
        &tip.clone().into(),
        mark,
    )?;
    Ok(BackupWitness::written(at.store()?, entry))
}

/// The entry `rev` records for each of `paths`, absent where it has none.
pub(super) fn entries_at(
    dir: &Path,
    rev: &str,
    paths: &[String],
) -> Result<std::collections::BTreeMap<String, String>, VcsError> {
    let wanted: BTreeSet<&str> = paths.iter().map(String::as_str).collect();
    Ok(
        super::text_fields(&["ls-tree", "-r", "-z", "--full-tree", rev], dir)?
            .into_iter()
            .filter_map(|record| {
                let (entry, path) = record.split_once('\t')?;
                wanted
                    .contains(path)
                    .then(|| (path.to_owned(), entry.to_owned()))
            })
            .collect(),
    )
}

/// The next-commit entry of each of `paths`, absent where there is none.
fn index_entries(
    dir: &Path,
    paths: &[String],
) -> Result<std::collections::BTreeMap<String, String>, VcsError> {
    let mut args = vec!["ls-files", "-s", "-z", "--full-name", "--"];
    args.extend(paths.iter().map(String::as_str));
    Ok(super::text_fields(&args, dir)?
        .into_iter()
        .filter_map(|record| {
            let (entry, path) = record.split_once('\t')?;
            let mut f = entry.split(' ');
            let (mode, object) = (f.next()?, f.next()?);
            Some((path.to_owned(), format!("{mode} blob {object}")))
        })
        .collect())
}

fn object_of(entry: &str) -> &str {
    entry.split(' ').nth(2).unwrap_or("")
}

/// Whether the file at `path` holds what `entry` records, absent where
/// `entry` is.
fn file_holds(dir: &Path, path: &str, entry: Option<&String>) -> bool {
    let on_disk = std::fs::symlink_metadata(dir.join(path));
    let Some(entry) = entry else {
        return on_disk.is_err();
    };
    let Ok(meta) = on_disk else {
        return false;
    };
    if entry.starts_with("120000 ") && meta.is_symlink() {
        let Ok(target) = std::fs::read_link(dir.join(path)) else {
            return false;
        };
        return GitVcs::run_bytes_in(&["cat-file", "blob", object_of(entry)], dir, &[], &[])
            .is_ok_and(|recorded| recorded == target.as_os_str().as_encoded_bytes());
    }
    if entry.starts_with("160000 ") {
        return meta.is_dir();
    }
    meta.is_file() && super::files_holding(dir, &[(path, object_of(entry))]).contains(path)
}

/// Write `rev`'s entry, or its absence, as the next-commit entry of each of
/// `paths`, in one locked write of the index; no file.
fn record_entries(
    bracket: &mut Bracket,
    rev: &str,
    paths: &[String],
) -> Result<std::collections::BTreeMap<String, String>, VcsError> {
    let dir = bracket.dir().to_path_buf();
    let entries = entries_at(&dir, rev, paths)?;
    let zero = "0".repeat(40);
    let mut info = Vec::new();
    for path in paths {
        match entries.get(path) {
            Some(entry) => {
                let mut f = entry.split(' ');
                let (mode, object) = (f.next().unwrap_or(""), f.nth(1).unwrap_or(""));
                info.extend_from_slice(format!("{mode} {object}\t{path}\0").as_bytes());
            }
            None => info.extend_from_slice(format!("0 {zero}\t{path}\0").as_bytes()),
        }
    }
    let out = bracket.git_with_input(["update-index", "-z", "--index-info"], &info)?;
    if !out.status.success() {
        let said = vcs_said(&out);
        return Err(bracket_failed(bracket, paths.to_vec(), said));
    }
    Ok(entries)
}

/// Write `rev`'s entry, or its absence, as each of `paths`' file and
/// next-commit entry: one locked index write, then the files from it.
fn write_paths_from(bracket: &mut Bracket, rev: &str, paths: &[String]) -> Result<(), VcsError> {
    if paths.is_empty() {
        return Ok(());
    }
    let dir = bracket.dir().to_path_buf();
    let entries = record_entries(bracket, rev, paths)?;
    let present: Vec<&String> = paths.iter().filter(|p| entries.contains_key(*p)).collect();
    if !present.is_empty() {
        let mut args = vec![
            "checkout-index".to_owned(),
            "-f".to_owned(),
            "--".to_owned(),
        ];
        args.extend(present.iter().map(|p| (*p).clone()));
        let out = bracket.git(args)?;
        if !out.status.success() {
            let said = vcs_said(&out);
            return Err(bracket_failed(bracket, paths.to_vec(), said));
        }
    }
    for path in paths.iter().filter(|p| !entries.contains_key(*p)) {
        let _ = std::fs::remove_file(dir.join(path));
    }
    Ok(())
}

fn set_aside_steps(
    bracket: &mut Bracket,
    backup: &CommitId,
    s: &CommitId,
    t: &CommitId,
    paths: &[String],
    set_back: Option<&RawRefName>,
) -> Result<(), VcsError> {
    let dir = bracket.dir().to_path_buf();
    {
        let held = super::whole_state::read(&dir, backup)?;
        let working = entries_at(&dir, &held.working, paths)?;
        let next = entries_at(&dir, &held.next_commit, paths)?;
        let staged = index_entries(&dir, paths)?;
        let out: Vec<String> = paths
            .iter()
            .filter(|p| {
                file_holds(&dir, p, working.get(*p))
                    && staged.get(*p).map(|e| object_of(e).to_owned())
                        == next.get(*p).map(|e| object_of(e).to_owned())
            })
            .cloned()
            .collect();
        write_paths_from(bracket, s.as_str(), &out)?;
        bracket.reached(1)?;
        crate::test_pause::point("setaside-taken-out");
    }
    {
        if s != t {
            super::refresh_stat_data(&dir);
            let out = bracket.git(["read-tree", "-m", "-u", s.as_str(), t.as_str()])?;
            if !out.status.success() {
                let said = vcs_said(&out);
                return Err(bracket_failed(bracket, paths.to_vec(), said));
            }
        }
        bracket.reached(2)?;
        crate::test_pause::point("setaside-moved");
    }
    match set_back {
        None => append_standing(bracket, t, "rwv: set aside and brought up")?,
        Some(branch) => {
            let out = bracket.git([
                "symbolic-ref",
                "-m",
                "rwv: set aside and brought up",
                "HEAD",
                &format!("refs/heads/{branch}"),
            ])?;
            if !out.status.success() {
                let said = vcs_said(&out);
                return Err(bracket_failed(bracket, Vec::new(), said));
            }
        }
    }
    bracket.reached(3)?;
    crate::test_pause::point("setaside-recorded");
    Ok(())
}

pub(super) fn commit(
    at: At<'_>,
    seen: &CheckoutView,
    what: CommitWhat,
    message: &str,
    notes: &[Annotation],
    key: Option<&RecordKey>,
) -> Result<Committed, VcsError> {
    let dir = at.dir;
    match (&what, super::integrate::composed_stands(at, seen)?) {
        (CommitWhat::Composed, _) => {
            return super::integrate::conclude(at, seen, message, notes, key)
        }
        (_, true) => return Err(refused(dir, Why::Stopped, Some(seen.clone()))),
        (_, false) => {}
    }
    startable(dir, seen)?;
    let On::Branch { tip: parent, .. } = &seen.on else {
        return Err(refused(dir, Why::Moved, Some(seen.clone())));
    };
    if !matches!(seen.standing, Standing::Current { .. }) {
        return Err(refused(dir, Why::Moved, Some(seen.clone())));
    }
    let (mut bracket, _now) = Bracket::open(
        dir,
        at.private_dir,
        seen,
        || at.view(),
        |seen, now| seen.on == now.on,
    )?;
    let message = super::with_trailers(message, notes);
    let scratch = Scratch::take(dir)?;
    let index = scratch.path("commit-index");
    let real = GitVcs::run_trimmed(
        ["rev-parse", "--path-format=absolute", "--git-path", "index"],
        dir,
    )?;
    super::scratch::copy_index(Path::new(&real), Path::new(&index))
        .map_err(|e| VcsError::io(format!("failed to copy the index {real}"), e))?;
    let in_index =
        |args: &[&str]| GitVcs::run_bytes_in(args, dir, &[], &[("GIT_INDEX_FILE", index.as_str())]);
    let paths: Vec<String> = match &what {
        CommitWhat::Paths(paths) => {
            match parent {
                Some(_) => in_index(&["read-tree", "HEAD"])?,
                None => in_index(&["read-tree", "--empty"])?,
            };
            let mut listing = vec!["ls-files", "-s", "-z", "--full-name", "--"];
            listing.extend(paths.iter().map(String::as_str));
            let staged = GitVcs::run_bytes_in(&listing, dir, &[], &[])?;
            if !staged.is_empty() {
                GitVcs::run_bytes_in(
                    &["update-index", "-z", "--index-info"],
                    dir,
                    &staged,
                    &[("GIT_INDEX_FILE", index.as_str())],
                )?;
            }
            let known = index_entries(dir, paths)?;
            let absent: Vec<&str> = paths
                .iter()
                .filter(|p| !known.contains_key(*p))
                .map(String::as_str)
                .collect();
            if !absent.is_empty() {
                let mut remove = vec!["update-index", "--force-remove", "--"];
                remove.extend(absent);
                in_index(&remove)?;
            }
            paths.clone()
        }
        CommitWhat::AllEdits => {
            in_index(&["add", "-u"])?;
            Vec::new()
        }
        CommitWhat::Composed => unreachable!("a composed result is concluded before this"),
    };
    let tree = String::from_utf8_lossy(&in_index(&["write-tree"])?)
        .trim()
        .to_owned();
    bracket.mark(Marker::new(
        Operation::Commit,
        key.cloned(),
        Standpoint::of(seen),
        Intent::Commit {
            parent: parent.clone(),
            tree,
            message: message.clone(),
        },
    ))?;
    crate::test_pause::point("commit-marked");
    let mut args = vec![
        "commit".to_owned(),
        "-q".to_owned(),
        "-m".to_owned(),
        message,
    ];
    let out = match &what {
        CommitWhat::Paths(_) => {
            let _ = paths;
            let mut command = super::git_command();
            command
                .args(args)
                .current_dir(dir)
                .env("GIT_INDEX_FILE", &index);
            bracket.run(command, None)?
        }
        CommitWhat::AllEdits => {
            args.push("-a".to_owned());
            bracket.git(args)?
        }
        CommitWhat::Composed => unreachable!("a composed result is concluded before this"),
    };
    drop(scratch);
    if !out.status.success() {
        let said = vcs_said(&out);
        let tip = branch_tip(dir, seen.on.branch().expect("on a branch"))?;
        if tip.as_ref() == parent.as_ref() {
            bracket.unmark()?;
            return Err(VcsError::refused(dir, Why::HookRefused { said }));
        }
        return Err(bracket.failed(Vec::new(), said));
    }
    crate::test_pause::point("commit-made");
    let now = at.view()?;
    let id = now.on.commit().cloned().expect("a commit was made");
    let parent_now = GitVcs::run_trimmed(["rev-parse", &format!("{}^", id.as_str())], dir).ok();
    if parent_now.as_deref() != parent.as_ref().map(CommitId::as_str) {
        let effect = effect_between(at.dir, seen, &now);
        let _ = bracket.unmark();
        return Err(VcsError::Refused {
            repo: dir.to_path_buf(),
            refusal: Box::new(Refusal {
                why: Why::Moved,
                now: Some(crate::vcs::Now::Checkout(Box::new(now))),
                effect: Some(effect),
            }),
        });
    }
    if let Some(key) = key {
        write_record(dir, key, &Outcome::Committed { id: id.clone() })?;
    }
    bracket.unmark()?;
    let view = at.view()?;
    let effect = effect_between(at.dir, seen, &view);
    Ok(Committed {
        id: Some(id),
        view,
        effect,
    })
}

pub(super) fn recover(
    at: At<'_>,
    seen: &CheckoutView,
    how: RecoverHow,
) -> Result<Recovered, VcsError> {
    let dir = at.dir;
    let Some((bracket, marker)) = Bracket::take_over(dir, at.private_dir, how)? else {
        if seen.interrupted.is_none() {
            return Err(refused(dir, Why::Moved, Some(seen.clone())));
        }
        return Ok(Recovered::NothingWritten { view: at.view()? });
    };
    if index_lock_held(dir) {
        return Err(refused(dir, Why::Busy(crate::vcs::BusyBy::VcsMark), None));
    }
    match how {
        RecoverHow::Abandon => abandon(at, bracket, &marker),
        RecoverHow::Resolve => match marker.intent.clone() {
            Intent::BringUp {
                files_at,
                tip,
                paths,
            } => resolve_bring_up(at, bracket, &marker, &files_at, &tip, &paths),
            Intent::Advance { branch, from, to } => {
                resolve_move(at, bracket, &marker, Move::Advance { branch, from, to })
            }
            Intent::Switch { branch, tip, .. } => resolve_move(
                at,
                bracket,
                &marker,
                Move::Switch {
                    from: marker.start.clone(),
                    branch,
                    tip,
                },
            ),
            Intent::Detach { at: to } => resolve_move(
                at,
                bracket,
                &marker,
                Move::Detach {
                    from: marker.start.clone(),
                    to,
                },
            ),
            Intent::SetAside {
                backup,
                paths,
                files_at,
                tip,
                ..
            } => resolve_set_aside(at, bracket, &marker, &backup.name, &files_at, &tip, &paths),
            Intent::Commit {
                parent,
                tree,
                message,
            } => resolve_commit(at, bracket, &marker, &parent, &tree, &message),
            Intent::CreateCheckout { .. } | Intent::RemoveCheckout { .. } => {
                Err(refused(dir, Why::Unsupported, None))
            }
            Intent::RestoreBackup { .. } => super::restore_backup::resolve(at, bracket, &marker),
            Intent::Carry(intent) => recover_carry(at, bracket, &marker, intent),
            Intent::Replay { .. }
            | Intent::Merge { .. }
            | Intent::Copy { .. }
            | Intent::Resume { .. }
            | Intent::Restore { .. } => super::integrate::resolve(at, bracket, &marker),
        },
    }
}

fn head_now(dir: &Path) -> (Option<RawRefName>, Option<CommitId>) {
    let on = GitVcs::run_trimmed(["symbolic-ref", "-q", "HEAD"], dir)
        .ok()
        .and_then(|r| r.strip_prefix("refs/heads/").map(RawRefName::new));
    let tip = GitVcs::run_trimmed(["rev-parse", "--verify", "-q", "HEAD"], dir)
        .ok()
        .and_then(|h| CommitId::parse(&h).ok());
    (on, tip)
}

fn finished(
    at: At<'_>,
    bracket: Bracket,
    marker: &Marker,
    outcome: Outcome,
    kept: Vec<BackupWitness>,
) -> Result<Recovered, VcsError> {
    if let Some(key) = recorded_under(marker.operation, marker.key.as_ref()) {
        write_record(at.dir, key, &outcome)?;
    }
    bracket.unmark()?;
    let view = at.view()?;
    let edits = match outcome {
        Outcome::Brought { edits, .. } => Some(edits),
        Outcome::Committed { .. } | Outcome::Integrated { .. } => None,
    };
    Ok(Recovered::Finished {
        effect: kept_effect(&kept),
        view,
        outcome: edits,
        kept,
    })
}

pub(super) fn kept_effect(kept: &[BackupWitness]) -> Effect {
    Effect::Many(
        kept.iter()
            .map(|w| Effect::Backup {
                entry: w.backup().clone(),
                kept: true,
            })
            .collect(),
    )
}

fn moved(dir: &Path) -> VcsError {
    refused(dir, Why::Moved, None)
}

/// Keep the whole state of the checkout as a restore point, where it differs from
/// HEAD.
fn keep_whole_state(at: At<'_>, marker: &Marker) -> Result<Vec<BackupWitness>, VcsError> {
    let source = match &marker.start.on {
        Some(b) => BackupSource::Branch(b.clone()),
        None => BackupSource::DetachedHead,
    };
    let (_, head) = head_now(at.dir);
    let (entry, _) =
        super::whole_state::keep_whole_state_now(at.dir, &source, None, head.as_ref(), &[])?;
    Ok(vec![BackupWitness::written(at.store()?, entry)])
}

/// The per-path finish from `s` to `t` with HEAD at `head`: a file or entry
/// at `s` is written to `t`, one at `t` is done, and any other is left and
/// kept. Returns whether anything was left.
fn finish_paths(
    bracket: &mut Bracket,
    s: &CommitId,
    t: &CommitId,
    paths: &[String],
) -> Result<bool, VcsError> {
    let dir = bracket.dir().to_path_buf();
    let at_s = entries_at(&dir, s.as_str(), paths)?;
    let at_t = entries_at(&dir, t.as_str(), paths)?;
    let staged = index_entries(&dir, paths)?;
    let obj = |e: Option<&String>| e.map(|e| object_of(e).to_owned());
    let mut write = Vec::new();
    let mut left = false;
    for p in paths {
        let file_s = file_holds(&dir, p, at_s.get(p));
        let file_t = file_holds(&dir, p, at_t.get(p));
        let idx = obj(staged.get(p));
        let idx_s = idx == obj(at_s.get(p));
        let idx_t = idx == obj(at_t.get(p));
        match (file_s || file_t, idx_s || idx_t) {
            (true, true) if file_t && idx_t => {}
            (true, true) => write.push(p.clone()),
            _ => left = true,
        }
    }
    write_paths_from(bracket, t.as_str(), &write)?;
    Ok(left)
}

fn resolve_bring_up(
    at: At<'_>,
    mut bracket: Bracket,
    marker: &Marker,
    s: &CommitId,
    t: &CommitId,
    paths: &[String],
) -> Result<Recovered, VcsError> {
    let (on, tip) = head_now(at.dir);
    if on != marker.start.on || tip.as_ref() != Some(t) {
        return Err(moved(at.dir));
    }
    let dir = at.dir;
    let standings = path_standings(dir, Some(s))?;
    let planned = |x: &&crate::vcs::PathStanding| paths.contains(&x.path);
    let left = standings
        .iter()
        .filter(planned)
        .any(|x| x.file == Holds::Other || x.index == Holds::Other);
    let kept = if left {
        keep_whole_state(at, marker)?
    } else {
        Vec::new()
    };
    let files: Vec<String> = standings
        .iter()
        .filter(planned)
        .filter(|x| x.file == Holds::LeftTip && x.index != Holds::Other)
        .map(|x| x.path.clone())
        .collect();
    let entries: Vec<String> = standings
        .iter()
        .filter(planned)
        .filter(|x| x.index == Holds::LeftTip && x.file != Holds::Other)
        .map(|x| x.path.clone())
        .collect();
    for (scope, which) in [
        (RefreshScope::FilesOnly, &files),
        (RefreshScope::RecordOnly, &entries),
    ] {
        match refresh_paths_if_left(dir, s, t, which, scope)? {
            RefreshWrite::Written => {}
            RefreshWrite::Declined { vcs_said } => {
                return Err(bracket.failed(which.clone(), vcs_said))
            }
            RefreshWrite::Unresolved => {
                return Err(bracket.failed(which.clone(), "unresolved conflicts".to_owned()))
            }
        }
    }
    append_standing(&mut bracket, t, "rwv: brought up")?;
    let outcome = Outcome::Brought {
        stands_on: t.clone(),
        wrote: paths.to_vec(),
        edits: EditsOutcome::None,
    };
    finished(at, bracket, marker, outcome, kept)
}

fn finish_paths_would_leave(
    dir: &Path,
    s: &CommitId,
    t: &CommitId,
    paths: &[String],
) -> Result<bool, VcsError> {
    let at_s = entries_at(dir, s.as_str(), paths)?;
    let at_t = entries_at(dir, t.as_str(), paths)?;
    let staged = index_entries(dir, paths)?;
    let obj = |e: Option<&String>| e.map(|e| object_of(e).to_owned());
    Ok(paths.iter().any(|p| {
        let file_ok = file_holds(dir, p, at_s.get(p)) || file_holds(dir, p, at_t.get(p));
        let idx = obj(staged.get(p));
        let idx_ok = idx == obj(at_s.get(p)) || idx == obj(at_t.get(p));
        !(file_ok && idx_ok)
    }))
}

enum Move {
    Advance {
        branch: RawRefName,
        from: CommitId,
        to: CommitId,
    },
    Switch {
        from: Standpoint,
        branch: RawRefName,
        tip: CommitId,
    },
    Detach {
        from: Standpoint,
        to: CommitId,
    },
}

fn resolve_move(
    at: At<'_>,
    mut bracket: Bracket,
    marker: &Marker,
    m: Move,
) -> Result<Recovered, VcsError> {
    let dir = at.dir;
    let (on, tip) = head_now(dir);
    let (s, t, at_end, at_start) = match &m {
        Move::Advance { branch, from, to } => (
            from.clone(),
            to.clone(),
            on.as_ref() == Some(branch) && tip.as_ref() == Some(to),
            on.as_ref() == Some(branch) && tip.as_ref() == Some(from),
        ),
        Move::Switch {
            from,
            branch,
            tip: t,
        } => (
            match &from.tip {
                Some(tip) => tip.clone(),
                None => empty_tree(dir)?,
            },
            t.clone(),
            on.as_ref() == Some(branch),
            on == from.on && tip == from.tip,
        ),
        Move::Detach { from, to } => (
            from.tip.clone().expect("a detach starts on a commit"),
            to.clone(),
            on.is_none() && tip.as_ref() == Some(to),
            on == from.on && tip == from.tip,
        ),
    };
    let paths = changed_between(dir, &s, &t)?;
    if at_end {
        let outcome = Outcome::Brought {
            stands_on: t,
            wrote: paths,
            edits: EditsOutcome::None,
        };
        return finished(at, bracket, marker, outcome, Vec::new());
    }
    if !at_start {
        return Err(moved(dir));
    }
    let nothing_written = paths.is_empty() || !finish_paths_would_differ_from_s(dir, &s, &paths)?;
    if nothing_written && marker.phase == 0 {
        bracket.unmark()?;
        return Ok(Recovered::NothingWritten { view: at.view()? });
    }
    let kept = if finish_paths_would_leave(dir, &s, &t, &paths)? {
        keep_whole_state(at, marker)?
    } else {
        Vec::new()
    };
    finish_paths(&mut bracket, &s, &t, &paths)?;
    let out = match &m {
        Move::Advance { branch, from, to } => bracket.git([
            "update-ref",
            "-m",
            "rwv: advanced",
            &format!("refs/heads/{branch}"),
            to.as_str(),
            from.as_str(),
        ])?,
        Move::Switch { branch, tip: t, .. } => {
            if branch_tip(dir, branch)?.is_none() {
                let out = bracket.git([
                    "update-ref",
                    "-m",
                    "rwv: switched",
                    &format!("refs/heads/{branch}"),
                    t.as_str(),
                    "",
                ])?;
                if !out.status.success() {
                    return Err(bracket.failed(Vec::new(), vcs_said(&out)));
                }
            }
            bracket.git([
                "symbolic-ref",
                "-m",
                "rwv: switched",
                "HEAD",
                &format!("refs/heads/{branch}"),
            ])?
        }
        Move::Detach { to, .. } => bracket.git([
            "update-ref",
            "--no-deref",
            "-m",
            "rwv: detached",
            "HEAD",
            to.as_str(),
        ])?,
    };
    if !out.status.success() {
        let said = vcs_said(&out);
        return Err(bracket.failed(Vec::new(), said));
    }
    if matches!(m, Move::Advance { .. }) {
        append_standing(&mut bracket, &t, "rwv: advanced")?;
    }
    let outcome = Outcome::Brought {
        stands_on: t,
        wrote: paths,
        edits: EditsOutcome::None,
    };
    finished(at, bracket, marker, outcome, kept)
}

fn finish_paths_would_differ_from_s(
    dir: &Path,
    s: &CommitId,
    paths: &[String],
) -> Result<bool, VcsError> {
    let at_s = entries_at(dir, s.as_str(), paths)?;
    let staged = index_entries(dir, paths)?;
    Ok(paths.iter().any(|p| {
        !file_holds(dir, p, at_s.get(p))
            || staged.get(p).map(|e| object_of(e).to_owned())
                != at_s.get(p).map(|e| object_of(e).to_owned())
    }))
}

#[allow(clippy::too_many_arguments)]
fn resolve_set_aside(
    at: At<'_>,
    mut bracket: Bracket,
    marker: &Marker,
    backup: &str,
    s: &CommitId,
    t: &CommitId,
    paths: &[String],
) -> Result<Recovered, VcsError> {
    let dir = at.dir;
    let (on, tip) = head_now(dir);
    let set_back = match &marker.intent {
        Intent::SetAside { set_back, .. } => set_back.clone(),
        _ => None,
    };
    if let Some(branch) = &set_back {
        if on.as_ref() == Some(branch) {
            release_set_back(at)?;
            let outcome = Outcome::Brought {
                stands_on: t.clone(),
                wrote: paths.to_vec(),
                edits: EditsOutcome::SetAside {
                    backup: BackupName::new(backup),
                },
            };
            return finished(at, bracket, marker, outcome, Vec::new());
        }
        if on.is_some() || tip.as_ref() != Some(s) {
            return Err(moved(dir));
        }
    } else if on != marker.start.on || tip.as_ref() != Some(t) {
        return Err(moved(dir));
    }
    let backup_tip = GitVcs::run_trimmed(
        [
            "rev-parse",
            "--verify",
            "-q",
            &format!("{}/{backup}^{{commit}}", super::RwvRef::Backup.namespace()),
        ],
        dir,
    )
    .ok()
    .and_then(|h| CommitId::parse(&h).ok())
    .ok_or_else(|| VcsError::NotInStore {
        repo: dir.to_path_buf(),
        id: backup.to_owned(),
    })?;
    out_of_its_way(dir, s, t, paths)?;
    let phase = marker.phase;
    let kept = if phase >= 1 && finish_paths_would_leave(dir, s, t, &changed_between(dir, s, t)?)? {
        keep_whole_state(at, marker)?
    } else {
        Vec::new()
    };
    if phase >= 1 && set_back.is_none() {
        let moved_paths = changed_between(dir, s, t)?;
        finish_paths(&mut bracket, s, t, &moved_paths)?;
        bracket.reached(2)?;
        append_standing(&mut bracket, t, "rwv: set aside and brought up")?;
    } else {
        set_aside_steps(&mut bracket, &backup_tip, s, t, paths, set_back.as_ref())?;
        if set_back.is_some() {
            release_set_back(at)?;
        }
    }
    let outcome = Outcome::Brought {
        stands_on: t.clone(),
        wrote: paths.to_vec(),
        edits: EditsOutcome::SetAside {
            backup: BackupName::new(backup),
        },
    };
    finished(at, bracket, marker, outcome, kept)
}

fn resolve_commit(
    at: At<'_>,
    bracket: Bracket,
    marker: &Marker,
    parent: &Option<CommitId>,
    tree: &str,
    message: &str,
) -> Result<Recovered, VcsError> {
    let dir = at.dir;
    let (on, tip) = head_now(dir);
    if on != marker.start.on {
        return Err(moved(dir));
    }
    if tip == *parent {
        bracket.unmark()?;
        return Ok(Recovered::NothingWritten { view: at.view()? });
    }
    let Some(tip) = tip else {
        return Err(moved(dir));
    };
    let made = GitVcs::run(["cat-file", "commit", tip.as_str()], dir)?;
    let (header, body) = made.split_once("\n\n").unwrap_or((&made, ""));
    let tree_ok = header.lines().any(|l| l == format!("tree {tree}"));
    let parent_ok = header
        .lines()
        .filter(|l| l.starts_with("parent "))
        .eq(parent
            .iter()
            .map(|p| format!("parent {}", p.as_str()))
            .collect::<Vec<_>>()
            .iter()
            .map(String::as_str));
    if !(tree_ok && parent_ok && body.trim_end() == message.trim_end()) {
        return Err(moved(dir));
    }
    finished(
        at,
        bracket,
        marker,
        Outcome::Committed { id: tip },
        Vec::new(),
    )
}

fn abandon(at: At<'_>, bracket: Bracket, marker: &Marker) -> Result<Recovered, VcsError> {
    let mut kept = keep_whole_state(at, marker)?;
    if let Some(start) = &marker.start.tip {
        if !reached_by_a_branch(at.dir, start)? {
            let source = match &marker.start.on {
                Some(b) => BackupSource::Branch(b.clone()),
                None => BackupSource::DetachedHead,
            };
            let entry = GitVcs::write_backup_ref(at.dir, &source, &start.clone().into(), None)?;
            kept.push(BackupWitness::written(at.store()?, entry));
        }
    }
    bracket.unmark()?;
    Ok(Recovered::Abandoned {
        view: at.view()?,
        effect: kept_effect(&kept),
        kept,
    })
}

fn record_ref(key: &RecordKey) -> Option<String> {
    match key {
        RecordKey::Op { op, n } => Some(format!("{}/{op}/{n}", super::RwvRef::Records.namespace())),
        RecordKey::Checkout { .. } => None,
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
enum StoredOutcome {
    Brought {
        stands_on: CommitId,
        wrote: Vec<String>,
        set_aside: Option<String>,
    },
    Committed {
        id: CommitId,
    },
    Integrated {
        tip: CommitId,
        map: Vec<(CommitId, Option<CommitId>)>,
        written: Vec<CommitId>,
        superseded: Vec<CommitId>,
        complete: bool,
        derived_resolved: Vec<String>,
    },
    /// The VCS's own operation an integration left stopped in the checkout
    /// at `dir`; `composed` where it waits for core to conclude it.
    Stopped {
        dir: std::path::PathBuf,
        kind: StoredKind,
        cut_short: bool,
        composed: bool,
    },
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
enum StoredKind {
    Replay,
    Merge,
    Copy,
}

/// The outcome under an op key: a commit whose tree holds it and whose
/// parent keeps the commit it names reachable.
pub(super) fn write_record(dir: &Path, key: &RecordKey, outcome: &Outcome) -> Result<(), VcsError> {
    let Some(name) = record_ref(key) else {
        return Ok(());
    };
    let (stored, keeps) = match outcome {
        Outcome::Brought {
            stands_on,
            wrote,
            edits,
        } => (
            StoredOutcome::Brought {
                stands_on: stands_on.clone(),
                wrote: wrote.clone(),
                set_aside: match edits {
                    EditsOutcome::SetAside { backup } => Some(backup.as_str().to_owned()),
                    _ => None,
                },
            },
            stands_on.clone(),
        ),
        Outcome::Committed { id } => (StoredOutcome::Committed { id: id.clone() }, id.clone()),
        Outcome::Integrated {
            tip,
            rewrites,
            derived_resolved,
        } => (
            StoredOutcome::Integrated {
                tip: tip.clone(),
                map: rewrites.map.clone(),
                written: rewrites.written.clone(),
                superseded: rewrites.superseded.clone(),
                complete: rewrites.complete,
                derived_resolved: derived_resolved.clone(),
            },
            tip.clone(),
        ),
    };
    write_stored(dir, &name, &stored, &keeps)
}

/// Record under `key` that the VCS's own operation an integration began at
/// `start` stands stopped in the checkout at `dir`.
pub(super) fn write_stop(
    dir: &Path,
    key: &RecordKey,
    kind: crate::vcs::StoppedKind,
    cut_short: bool,
    start: &CommitId,
    composed: bool,
) -> Result<(), VcsError> {
    let Some(name) = record_ref(key) else {
        return Ok(());
    };
    let kind = match kind {
        crate::vcs::StoppedKind::Merge => StoredKind::Merge,
        crate::vcs::StoppedKind::Copy => StoredKind::Copy,
        _ => StoredKind::Replay,
    };
    let stored = StoredOutcome::Stopped {
        dir: dir.to_path_buf(),
        kind,
        cut_short,
        composed,
    };
    write_stored(dir, &name, &stored, start)
}

fn write_stored(
    dir: &Path,
    name: &str,
    stored: &StoredOutcome,
    keeps: &CommitId,
) -> Result<(), VcsError> {
    let json = serde_json::to_vec(stored).expect("an outcome serializes");
    let blob = GitVcs::run_with_stdin(["hash-object", "-w", "--stdin"], dir, &json)?;
    let tree = GitVcs::run_with_stdin(
        ["mktree"],
        dir,
        format!("100644 blob {}\toutcome\n", blob.trim()).as_bytes(),
    )?;
    let earlier = GitVcs::run_trimmed(["rev-parse", "--verify", "-q", name], dir).ok();
    let mut args = vec![
        "-c".to_owned(),
        "user.name=rwv".to_owned(),
        "-c".to_owned(),
        "user.email=rwv@localhost".to_owned(),
        "commit-tree".to_owned(),
        tree.trim().to_owned(),
        "-p".to_owned(),
        keeps.as_str().to_owned(),
    ];
    if let Some(earlier) = &earlier {
        args.extend(["-p".to_owned(), earlier.clone()]);
    }
    args.extend(["-m".to_owned(), "rwv record".to_owned()]);
    let commit = GitVcs::run_trimmed(args, dir)?;
    GitVcs::run(["update-ref", name, &commit], dir)?;
    Ok(())
}

pub(super) fn common_dir_of(dir: &Path) -> Result<std::path::PathBuf, VcsError> {
    Ok(super::topology::of(dir)?.common_dir.clone())
}

/// The view of the checkout at `dir`, read through its handle.
pub(super) fn view_of(dir: &Path) -> Result<CheckoutView, VcsError> {
    super::handle::open(dir)?.view()
}

pub(super) fn private_dir_of(dir: &Path) -> Result<std::path::PathBuf, VcsError> {
    if let Some(super::GitDirLink::Owned(private) | super::GitDirLink::Linked(private)) =
        super::git_dir_link(dir)
    {
        if private.is_dir() {
            return Ok(private);
        }
    }
    Ok(super::topology::of(dir)?.git_dir.clone())
}

fn checkout_record(dir: &Path, id: crate::vcs::RecordId) -> Result<Option<OpRecord>, VcsError> {
    let Some(record) = super::checkout_record::read(&private_dir_of(dir)?)? else {
        return Ok(None);
    };
    if record.id != id {
        return Ok(None);
    }
    let done = match &record.body {
        super::checkout_record::RecordBody::SetAside { backup, stands_on } => {
            Some(Outcome::Brought {
                stands_on: stands_on.clone(),
                wrote: Vec::new(),
                edits: EditsOutcome::SetAside {
                    backup: BackupName::new(backup.name.as_str()),
                },
            })
        }
        super::checkout_record::RecordBody::RestoredBackup { .. } => None,
        super::checkout_record::RecordBody::Carry { at, carries, .. } => Some(Outcome::Brought {
            stands_on: CommitId::parse(at).map_err(|_| {
                VcsError::unreadable(
                    dir.to_path_buf(),
                    format!("the carry's record names {at}, not a commit"),
                )
            })?,
            wrote: Vec::new(),
            edits: EditsOutcome::Carried {
                carries: write::report(dir, carries)?
                    .into_iter()
                    .map(seam_carried)
                    .collect(),
                held: None,
            },
        }),
    };
    Ok(Some(OpRecord {
        key: RecordKey::Checkout {
            dir: dir.to_path_buf(),
            id,
        },
        done: done.filter(|_| record.stop.is_none()),
        stop: record
            .stop
            .as_ref()
            .map(super::checkout_record::StoredHold::hold),
        vcs_stop: None,
    }))
}

pub(super) fn record(store: &Path, key: &RecordKey) -> Result<Option<OpRecord>, VcsError> {
    if let RecordKey::Checkout { dir, id } = key {
        return checkout_record(dir, *id);
    }
    let Some(name) = record_ref(key) else {
        return Ok(None);
    };
    let Ok(text) = GitVcs::run(["cat-file", "blob", &format!("{name}:outcome")], store) else {
        return Ok(None);
    };
    let stored: StoredOutcome = serde_json::from_str(&text).map_err(|e| {
        VcsError::unreadable(store.to_path_buf(), format!("{name} does not read: {e:#}"))
    })?;
    let done = match stored {
        StoredOutcome::Brought {
            stands_on,
            wrote,
            set_aside,
        } => Outcome::Brought {
            stands_on,
            wrote,
            edits: match set_aside {
                Some(b) => EditsOutcome::SetAside {
                    backup: BackupName::new(b),
                },
                None => EditsOutcome::None,
            },
        },
        StoredOutcome::Committed { id } => Outcome::Committed { id },
        StoredOutcome::Integrated {
            tip,
            map,
            written,
            superseded,
            complete,
            derived_resolved,
        } => Outcome::Integrated {
            tip,
            rewrites: crate::vcs::Rewrites {
                map,
                written,
                superseded,
                complete,
            },
            derived_resolved,
        },
        StoredOutcome::Stopped {
            dir,
            kind,
            cut_short,
            ..
        } => {
            let finished = super::integrate::finished_outside(&dir)?;
            let kind = match kind {
                StoredKind::Replay => crate::vcs::StoppedKind::Replay,
                StoredKind::Merge => crate::vcs::StoppedKind::Merge,
                StoredKind::Copy => crate::vcs::StoppedKind::Copy,
            };
            return Ok(Some(OpRecord {
                key: key.clone(),
                vcs_stop: finished
                    .is_none()
                    .then_some(crate::vcs::VcsStop { kind, cut_short }),
                done: finished,
                stop: None,
            }));
        }
    };
    Ok(Some(OpRecord {
        key: key.clone(),
        done: Some(done),
        stop: None,
        vcs_stop: None,
    }))
}

pub(super) fn release(
    store: &Path,
    key: &RecordKey,
    which: crate::vcs::RecordRelease,
) -> Result<Effect, VcsError> {
    if let RecordKey::Checkout { dir, id } = key {
        super::checkout_record::release(&private_dir_of(dir)?, *id)?;
    }
    let mut effects = Vec::new();
    if let Some(name) = record_ref(key) {
        if which == crate::vcs::RecordRelease::KeepUnreached {
            for held in commits_a_record_holds(store, &name)? {
                if GitVcs::commits_reached_by_no_branch(
                    &GitVcs::work_dir_for_store(store),
                    &held.clone().into(),
                    crate::vcs::RemoteTracking::Counted,
                )?
                .is_empty()
                {
                    continue;
                }
                let entry = GitVcs::write_backup_ref(
                    store,
                    &BackupSource::DetachedHead,
                    &held.into(),
                    None,
                )?;
                effects.push(Effect::Backup { entry, kept: true });
            }
        }
        let _ = GitVcs::run(["update-ref", "-d", &name], store);
        super::integrate::forget_released(store, key)?;
    }
    effects.push(Effect::Record {
        key: key.clone(),
        kept: false,
    });
    Ok(match effects.len() {
        1 => effects.remove(0),
        _ => Effect::Many(effects),
    })
}

/// The commits the record at `name` keeps reachable: the first parent of
/// each version of it, the later versions reaching the earlier as their
/// second parent.
fn commits_a_record_holds(store: &Path, name: &str) -> Result<Vec<CommitId>, VcsError> {
    let mut held = Vec::new();
    let mut at = GitVcs::run_trimmed(["rev-parse", "--verify", "-q", name], store).ok();
    while let Some(version) = at {
        if let Some(first) = GitVcs::run_trimmed(
            ["rev-parse", "--verify", "-q", &format!("{version}^1")],
            store,
        )
        .ok()
        .and_then(|id| CommitId::parse(&id).ok())
        {
            held.push(first);
        }
        at = GitVcs::run_trimmed(
            ["rev-parse", "--verify", "-q", &format!("{version}^2")],
            store,
        )
        .ok();
    }
    held.dedup();
    Ok(held)
}

/// The carry's plan: every path it would write, and what it would not write
/// as planned. Nothing is written.
fn plan_carry(at: At<'_>, seen: &CheckoutView) -> Result<BringPlan, VcsError> {
    let dir = at.dir;
    let start = carry_start(at.private_dir, seen)?;
    let refused = |why| refusal(dir, why, seen);
    let planned = match super::carry_plan::plan(dir, &start.branch, &start.from)? {
        Ok(planned) => planned,
        Err(r) => return Err(refused(carry_refusal(r))),
    };
    let onto = planned.plan.onto.clone();
    let held = planned.held.iter().map(seam_held).collect();
    Ok(BringPlan {
        seen: seen.clone(),
        to: BringTo::BranchTip {
            edits: EditsPolicy::Carry,
        },
        from: Some(start.from),
        target: Some(onto),
        writes: planned.plan.paths.iter().map(|p| p.path.clone()).collect(),
        held,
        set_back: set_back_of(seen),
        same: Vec::new(),
    })
}

/// `bring(BranchTip { Carry })`: the carry under the checkout's bracket.
/// `read` reads the checkout as it stands.
fn bring_carry(at: At<'_>, plan: BringPlan) -> Result<Brought, VcsError> {
    let (dir, private_dir) = (at.dir, at.private_dir);
    let read = || at.view();
    let (bracket, now) = Bracket::open(dir, private_dir, &plan.seen, read, |a, b| {
        a.on == b.on && a.standing == b.standing
    })?;
    let start = carry_start(private_dir, &now)?;
    let before = CarryBefore::read(dir, &now)?;
    let mut frame = BracketFrame::new(bracket, private_dir, Standpoint::of(&now));
    let ended = write::carry(&mut frame, dir, start)?;
    drop(frame);
    brought(dir, ended, read, &before)
}

/// `recover` of an interrupted carry, its marker taken over.
fn recover_carry(
    at: At<'_>,
    bracket: Bracket,
    marker: &Marker,
    intent: write::CarryIntent,
) -> Result<Recovered, VcsError> {
    let (dir, private_dir) = (at.dir, at.private_dir);
    let read = || at.view();
    let record = write::read_record(private_dir)?;
    let before = CarryBefore::read(dir, &read()?)?;
    let mut frame = BracketFrame::new(bracket, private_dir, marker.start.clone());
    let finished = write::finish(&mut frame, dir, intent, record)?;
    drop(frame);
    Ok(match finished {
        write::Finished::Ended(ended) => {
            let b = brought(dir, ended, read, &before)?;
            Recovered::Finished {
                view: b.view,
                effect: b.effect,
                outcome: Some(b.edits),
                kept: Vec::new(),
            }
        }
        write::Finished::NothingWritten => Recovered::NothingWritten { view: read()? },
        write::Finished::LeftSetBack => {
            let view = read()?;
            let effect = before.effect(dir, &view)?;
            Recovered::LeftStopped { view, effect }
        }
        write::Finished::Moved => return Err(refusal(dir, Why::Moved, &read()?)),
        write::Finished::NotInStore => {
            return Err(VcsError::unreadable(
                dir.to_path_buf(),
                "the carry's restore point or plan is not in the store",
            ))
        }
    })
}

/// `resume(Continue)` of a carry stopped with a hold.
pub(super) fn resume_carry(at: At<'_>, seen: &CheckoutView) -> Result<Brought, VcsError> {
    let (dir, private_dir) = (at.dir, at.private_dir);
    let read = || at.view();
    let (bracket, now) = Bracket::open(dir, private_dir, seen, read, |a, b| a.on == b.on)?;
    let Some(record) = write::read_record(private_dir)?.filter(|r| {
        matches!(
            r.stop,
            Some(write::Stop::ConflictsBeforeMovingOn { .. })
                | Some(write::Stop::BranchGone)
                | Some(write::Stop::BranchElsewhere { .. })
        )
    }) else {
        return Err(bracket.refuse(Why::Unsupported, now));
    };
    if write::unresolved(dir)? {
        return Err(bracket.refuse(Why::Stopped, now));
    }
    let before = CarryBefore::read(dir, &now)?;
    let mut frame = BracketFrame::new(bracket, private_dir, Standpoint::of(&now));
    let ended = write::resume(&mut frame, dir, record)?;
    drop(frame);
    brought(dir, ended, read, &before)
}

/// Where a carry starts on `view`: a `Behind` checkout's branch and the
/// commit its files stand on, or a set-back checkout's recorded branch and
/// the commit it stands detached at.
fn carry_start(private_dir: &Path, view: &CheckoutView) -> Result<write::Start, VcsError> {
    match (&view.on, &view.standing) {
        (On::Branch { name, .. }, Standing::Behind { files_at }) => Ok(write::Start {
            branch: name.as_str().to_owned(),
            from: files_at.clone(),
            carries: Vec::new(),
        }),
        (On::Detached { at }, _) => match write::read_record(private_dir)? {
            Some(record)
                if record.stop == Some(write::Stop::SetBack) && record.at == at.as_str() =>
            {
                Ok(write::Start {
                    branch: record.branch,
                    from: at.clone(),
                    carries: record.carries,
                })
            }
            None if set_back(view) => Ok(write::Start {
                branch: view
                    .stopped
                    .as_ref()
                    .and_then(|s| s.moves_when_done.as_ref())
                    .map(|b| b.as_str().to_owned())
                    .unwrap_or_default(),
                from: at.clone(),
                carries: Vec::new(),
            }),
            _ => Err(VcsError::Refused {
                repo: private_dir.to_path_buf(),
                refusal: Box::new(Refusal {
                    why: Why::Unsupported,
                    now: None,
                    effect: None,
                }),
            }),
        },
        _ => Err(VcsError::Refused {
            repo: private_dir.to_path_buf(),
            refusal: Box::new(Refusal {
                why: Why::Unsupported,
                now: None,
                effect: None,
            }),
        }),
    }
}

fn carry_refusal(r: super::carry_plan::Refusal) -> Why {
    use super::carry_plan::Refusal as R;
    match r {
        R::Unresolved(paths) => Why::EditsHeld(
            paths
                .into_iter()
                .map(|path| Held {
                    path,
                    why: HeldWhy::Unresolved,
                })
                .collect(),
        ),
        R::BranchGone => Why::Moved,
        R::BranchElsewhere(dir) => Why::HeldBy(dir),
        R::Locked => Why::Busy(BusyBy::VcsMark),
    }
}

fn seam_held(h: &super::carry_plan::Held) -> Held {
    Held {
        path: h.path.clone(),
        why: match h.why {
            super::carry_plan::HeldWhy::InTheWay => HeldWhy::InTheWay,
            super::carry_plan::HeldWhy::NotCompared => HeldWhy::NotCompared,
        },
    }
}

fn refusal(dir: &Path, why: Why, now: &CheckoutView) -> VcsError {
    refused(dir, why, Some(now.clone()))
}

/// What a carry's effect is measured against: the checkout as the carry
/// found it, and the restore points its store held then.
struct CarryBefore {
    seen: CheckoutView,
    backups: std::collections::BTreeMap<String, CommitId>,
}

impl CarryBefore {
    fn read(dir: &Path, seen: &CheckoutView) -> Result<Self, VcsError> {
        Ok(Self {
            seen: seen.clone(),
            backups: backup_tips(dir)?,
        })
    }

    /// The branch the carry moved or attached, and each restore point it kept.
    fn effect(&self, dir: &Path, after: &CheckoutView) -> Result<Effect, VcsError> {
        let mut effects = vec![effect_between(dir, &self.seen, after)];
        for (name, tip) in backup_tips(dir)? {
            if self.backups.get(&name) != Some(&tip) {
                effects.push(Effect::Backup {
                    entry: GitVcs::backup_named(&name, tip),
                    kept: true,
                });
            }
        }
        Ok(Effect::Many(effects))
    }

    fn refused(&self, dir: &Path, why: Why, now: CheckoutView) -> VcsError {
        let effect = self.effect(dir, &now).ok();
        VcsError::Refused {
            repo: dir.to_path_buf(),
            refusal: Box::new(Refusal {
                why,
                now: Some(crate::vcs::Now::Checkout(Box::new(now))),
                effect,
            }),
        }
    }
}

fn backup_tips(dir: &Path) -> Result<std::collections::BTreeMap<String, CommitId>, VcsError> {
    let prefix = super::RwvRef::Backup.prefix();
    let listing = GitVcs::run(
        [
            "for-each-ref",
            "--format=%(objectname) %(refname)",
            prefix.trim_end_matches('/'),
        ],
        dir,
    )?;
    Ok(listing
        .lines()
        .filter_map(|line| {
            let (oid, refname) = line.split_once(' ')?;
            let name = refname.strip_prefix(&prefix)?;
            Some((name.to_owned(), CommitId::parse(oid).ok()?))
        })
        .collect())
}

fn brought(
    dir: &Path,
    ended: write::Ended,
    read: impl Fn() -> Result<CheckoutView, VcsError>,
    before: &CarryBefore,
) -> Result<Brought, VcsError> {
    let (carries, held) = match ended {
        write::Ended::Done(carries) => (carries, None),
        write::Ended::Stopped { stop, carries } => (carries, Some(seam_hold(stop)?)),
        write::Ended::Refused(r) => return Err(before.refused(dir, carry_refusal(r), read()?)),
        write::Ended::Held(h) => {
            return Err(before.refused(
                dir,
                Why::EditsHeld(h.iter().map(seam_held).collect()),
                read()?,
            ))
        }
        write::Ended::Failed(_) => return Err(before.refused(dir, Why::Interrupted, read()?)),
        write::Ended::Busy => return Err(before.refused(dir, Why::Busy(BusyBy::VcsMark), read()?)),
    };
    let wrote = carries
        .iter()
        .flat_map(|c| c.conflicts.iter().map(|x| x.path.clone()))
        .collect();
    let view = read()?;
    let mut effects = vec![before.effect(dir, &view)?];
    if let Some(record) = super::checkout_record::read(&private_dir_of(dir)?)? {
        effects.push(Effect::Record {
            key: RecordKey::Checkout {
                dir: dir.to_path_buf(),
                id: record.id,
            },
            kept: true,
        });
    }
    let effect = Effect::Many(effects);
    Ok(Brought {
        view,
        effect,
        wrote,
        edits: EditsOutcome::Carried {
            carries: carries.into_iter().map(seam_carried).collect(),
            held,
        },
    })
}

fn seam_hold(stop: write::Stop) -> Result<Hold, VcsError> {
    Ok(match stop {
        write::Stop::ConflictsBeforeMovingOn { to } => Hold::ConflictsBeforeMovingOn {
            to: CommitId::parse(&to).map_err(|_| {
                VcsError::unreadable(PathBuf::new(), format!("{to} is not a commit id"))
            })?,
        },
        write::Stop::BranchGone => Hold::BranchGone,
        write::Stop::BranchElsewhere { dir } => Hold::BranchElsewhere(dir),
        write::Stop::SetBack => Hold::SetBack,
        write::Stop::Done => unreachable!("a done carry is no stop"),
    })
}

fn seam_carried(c: write::Carried) -> Carried {
    Carried {
        branch: RawRefName::new(c.branch),
        from: c.from,
        stands_on: c.stands_on,
        conflicts: c
            .conflicts
            .into_iter()
            .map(|x| Conflict {
                path: x.path,
                kind: match x.kind {
                    write::Kind::ChangedAfterStop => ConflictKind::ChangedAfterStop,
                    write::Kind::Planned(k) => seam_conflict_kind(k),
                },
                base: None,
                yours: None,
                incoming: None,
            })
            .collect(),
        kept_in_backup: c
            .kept_in_backup
            .into_iter()
            .map(|k| KeptVersion {
                path: k.path,
                version: match k.version {
                    super::carry_plan::Version::Working => Version::Working,
                    super::carry_plan::Version::NextCommit => Version::NextCommit,
                },
                derived: k.derived,
            })
            .collect(),
        backup: BackupName::new(c.backup),
        finish_backup: c.finish_backup.map(BackupName::new),
        vcs_said: c.vcs_said,
    }
}

fn seam_conflict_kind(k: super::carry_plan::ConflictKind) -> ConflictKind {
    use super::carry_plan::ConflictKind as K;
    match k {
        K::Content => ConflictKind::Content,
        K::AddedBoth => ConflictKind::AddedBoth,
        K::DeletedByYou => ConflictKind::DeletedByYou,
        K::DeletedByIncoming => ConflictKind::DeletedByIncoming,
        K::NextCommitOnly => ConflictKind::NextCommitOnly,
        K::Nested => ConflictKind::Nested,
        K::Binary => ConflictKind::Binary,
        K::DeletedBoth => ConflictKind::DeletedBoth,
        K::AddedByYou => ConflictKind::AddedByYou,
        K::AddedByIncoming => ConflictKind::AddedByIncoming,
        K::Renamed => ConflictKind::Renamed,
        K::KindChanged => ConflictKind::KindChanged,
    }
}

#[cfg(test)]
mod tests {
    use super::super::bracket::{Bracket, Intent, Marker, Standpoint};
    use super::super::{git_command_in_test, GitVcs};
    use crate::vcs::{
        BringTo, CheckoutView, CommitId, CommitWhat, EditsOutcome, EditsPolicy, HeldWhy, On,
        Operation, RecoverHow, Recovered, Standing, Vcs, VcsError, Why,
    };
    use crate::whose::moves;
    use std::path::{Path, PathBuf};

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = git_command_in_test()
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn id(dir: &Path, rev: &str) -> CommitId {
        CommitId::parse(&git(dir, &["rev-parse", rev])).unwrap()
    }

    /// A store whose `main` holds `a.txt` and `b.txt`, and a linked checkout of
    /// it on `feat`, which `main` then moves past from the store's home: the
    /// linked checkout is left `Behind` at the first commit.
    struct Fixture {
        _tmp: tempfile::TempDir,
        home: PathBuf,
        linked: PathBuf,
        first: CommitId,
        second: CommitId,
    }

    fn fixture() -> Fixture {
        let tmp = crate::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir(&home).unwrap();
        git(&home, &["init", "-q", "--initial-branch=main"]);
        git(&home, &["config", "user.name", "t"]);
        git(&home, &["config", "user.email", "t@t"]);
        super::super::LineEndings::Verbatim.pin(&home);
        std::fs::write(home.join("a.txt"), "a1\n").unwrap();
        std::fs::write(home.join("b.txt"), "b1\n").unwrap();
        git(&home, &["add", "."]);
        git(&home, &["commit", "-q", "-m", "first"]);
        let first = id(&home, "HEAD");
        let linked = tmp.path().join("linked");
        git(
            &home,
            &[
                "worktree",
                "add",
                "-q",
                linked.to_str().unwrap(),
                "-b",
                "feat",
            ],
        );
        std::fs::write(home.join("a.txt"), "a2\n").unwrap();
        git(&home, &["commit", "-q", "-am", "second"]);
        let second = id(&home, "HEAD");
        Fixture {
            _tmp: tmp,
            home,
            linked,
            first,
            second,
        }
    }

    fn open(dir: &Path) -> crate::vcs::Checkout {
        GitVcs.open(dir).unwrap()
    }

    fn view(dir: &Path) -> CheckoutView {
        open(dir).view().unwrap()
    }

    fn behind(f: &Fixture) -> CheckoutView {
        git(
            &f.home,
            &["update-ref", "refs/heads/feat", f.second.as_str()],
        );
        let seen = view(&f.linked);
        assert_eq!(
            seen.standing,
            Standing::Behind {
                files_at: f.first.clone()
            }
        );
        seen
    }

    fn why(e: VcsError) -> Why {
        match e {
            VcsError::Refused { refusal, .. } => refusal.why,
            other => panic!("not a refusal: {other:#}"),
        }
    }

    #[test]
    fn a_bring_up_writes_the_moved_residue_and_reads_current() {
        let f = fixture();
        let seen = behind(&f);
        let c = open(&f.linked);
        let plan = c
            .plan_bring(
                &seen,
                BringTo::BranchTip {
                    edits: EditsPolicy::Refuse,
                },
            )
            .unwrap();
        assert_eq!(plan.writes, vec!["a.txt".to_owned()]);
        assert!(plan.held.is_empty());
        let brought = c.bring(plan, None).unwrap();
        assert_eq!(brought.view.standing, Standing::Current { recorded: true });
        assert!(brought.view.edits.is_empty(), "{:?}", brought.view.edits);
        assert_eq!(
            std::fs::read_to_string(f.linked.join("a.txt")).unwrap(),
            "a2\n"
        );
    }

    #[test]
    fn a_bring_up_refuses_an_edit_on_a_path_it_moves_and_writes_nothing() {
        let f = fixture();
        std::fs::write(f.linked.join("a.txt"), "mine\n").unwrap();
        let seen = behind(&f);
        let c = open(&f.linked);
        let plan = c
            .plan_bring(
                &seen,
                BringTo::BranchTip {
                    edits: EditsPolicy::Refuse,
                },
            )
            .unwrap();
        assert_eq!(plan.held.len(), 1);
        assert_eq!(plan.held[0].why, HeldWhy::EditedAndMoved);
        assert!(matches!(
            why(c.bring(plan, None).unwrap_err()),
            Why::EditsHeld(_)
        ));
        assert_eq!(
            std::fs::read_to_string(f.linked.join("a.txt")).unwrap(),
            "mine\n"
        );
        assert!(view(&f.linked).interrupted.is_none());
    }

    #[test]
    fn a_bring_planned_before_the_branch_moved_again_refuses_moved() {
        let f = fixture();
        let seen = behind(&f);
        let c = open(&f.linked);
        let plan = c
            .plan_bring(
                &seen,
                BringTo::BranchTip {
                    edits: EditsPolicy::Refuse,
                },
            )
            .unwrap();
        git(
            &f.home,
            &["update-ref", "refs/heads/feat", f.first.as_str()],
        );
        assert_eq!(why(c.bring(plan, None).unwrap_err()), Why::Moved);
    }

    #[test]
    fn an_advance_moves_the_branch_and_its_files_forward() {
        let f = fixture();
        let seen = view(&f.linked);
        let c = open(&f.linked);
        let plan = c
            .plan_bring(
                &seen,
                BringTo::Advance {
                    to: f.second.clone(),
                    warrant: crate::vcs::MoveWarrant::FastForward,
                },
            )
            .unwrap();
        let brought = c.bring(plan, None).unwrap();
        assert_eq!(brought.view.on.commit(), Some(&f.second));
        assert_eq!(brought.view.standing, Standing::Current { recorded: true });
    }

    /// A step git refuses: with the index lock free afterwards and the
    /// branch where it was, nothing was written and the marker is withdrawn
    /// as a move; with the lock held when git returns, a write may be cut
    /// short in it, so the step stands interrupted, its marker kept.
    /// A person's files on the way of a commit that brings `new/deep` and
    /// `plain`, and `a.txt` as a folder.
    #[test]
    fn a_move_is_held_over_what_it_would_write_over_or_take_away_and_goes_past_the_rest() {
        use HeldWhy::{EditedAndMoved, InTheWay};
        type Case<'a> = (&'a [(&'a str, &'a str)], &'a [(&'a str, HeldWhy)]);
        let cases: [Case; 8] = [
            (&[], &[]),
            (&[("beside", "mine\n"), ("b.txt", "mine\n")], &[]),
            (&[("plain", "brought\n"), ("new/deep", "brought\n")], &[]),
            (&[("new/beside", "mine\n")], &[]),
            (&[("a.txt", "mine\n")], &[("a.txt", EditedAndMoved)]),
            (&[("plain", "mine\n")], &[("plain", InTheWay)]),
            (&[("new", "mine\n")], &[("new/deep", InTheWay)]),
            (&[("plain/mine", "mine\n")], &[("plain/mine", InTheWay)]),
        ];
        for (stands, expected) in cases {
            let f = fixture();
            let write = |dir: &Path, path: &str, text: &str| {
                std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
                std::fs::write(dir.join(path), text).unwrap();
            };
            git(&f.home, &["rm", "-q", "a.txt"]);
            for path in ["a.txt/inner", "new/deep", "plain"] {
                write(&f.home, path, "brought\n");
            }
            git(&f.home, &["add", "."]);
            git(&f.home, &["commit", "-q", "-m", "third"]);
            let to = id(&f.home, "HEAD");
            for (path, text) in stands {
                write(&f.linked, path, text);
            }
            let c = open(&f.linked);

            let way = c.in_the_way(&view(&f.linked), &to, None).unwrap();

            let held: Vec<_> = way.held.iter().map(|h| (h.path.as_str(), h.why)).collect();
            assert_eq!(held, expected, "{stands:?}");
            let advance = BringTo::Advance {
                to: to.clone(),
                warrant: crate::vcs::MoveWarrant::FastForward,
            };
            let plan = c.plan_bring(&view(&f.linked), advance).unwrap();
            assert_eq!(plan.held, way.held);
            let done = c.bring(plan, None);
            assert_eq!(done.is_ok(), expected.is_empty(), "{stands:?}: {done:?}");
            for (path, text) in stands {
                let after = std::fs::read_to_string(f.linked.join(path)).unwrap();
                assert_eq!(after, *text, "{path}");
            }
        }
    }

    #[test]
    fn a_move_tells_an_unmerged_file_nobody_touched_from_one_somebody_changed() {
        for (text, held) in [("a1\n", None), ("mine\n", Some(HeldWhy::Unresolved))] {
            let f = fixture();
            let blob = git(&f.home, &["rev-parse", "main:b.txt"]);
            let sides = [1, 2, 3].map(|side| format!("100644 {blob} {side}\ta.txt\n"));
            let index = f._tmp.path().join("index");
            let absent = format!("0 {}\ta.txt\n", "0".repeat(40));
            std::fs::write(&index, absent + &sides.concat()).unwrap();
            let laid = git_command_in_test()
                .args(["update-index", "--index-info"])
                .stdin(std::fs::File::open(&index).unwrap())
                .current_dir(&f.linked)
                .status();
            assert!(laid.unwrap().success());
            std::fs::write(f.linked.join("a.txt"), text).unwrap();
            let [from, to] = [&f.first, &f.second];

            let way = moves::judged(&GitVcs, &f.linked, [from, to], true, None).unwrap();

            let told: Vec<_> = way.held.iter().map(|h| (h.path.as_str(), h.why)).collect();
            assert_eq!(told, Vec::from_iter(held.map(|why| ("a.txt", why))));
            assert_eq!(way.unmerged.is_empty(), held.is_some(), "{way:?}");
            let gits = open(&f.linked).in_the_way(&view(&f.linked), to, None);
            assert_eq!(gits.unwrap().held[0].why, HeldWhy::Unresolved);
        }
    }

    #[test]
    fn a_move_says_of_what_is_in_its_way_whether_it_is_ignored_or_a_repository() {
        let f = fixture();
        std::fs::write(f.home.join("new"), "brought\n").unwrap();
        git(&f.home, &["add", "."]);
        git(&f.home, &["commit", "-q", "-m", "third"]);
        let to = id(&f.home, "HEAD");
        let why = || {
            let way = moves::judged(&GitVcs, &f.linked, [&f.first, &to], true, None).unwrap();
            let whys: Vec<_> = way.held.iter().map(|held| held.why).collect();
            whys
        };
        let new = f.linked.join("new");
        std::fs::write(&new, "mine\n").unwrap();
        assert_eq!(why(), [HeldWhy::InTheWay]);
        std::fs::create_dir_all(f.home.join(".git/info")).unwrap();
        std::fs::write(f.home.join(".git/info/exclude"), "new\n").unwrap();
        assert_eq!(why(), [HeldWhy::Ignored]);
        std::fs::remove_file(&new).unwrap();
        std::fs::create_dir(&new).unwrap();
        git(&new, &["init", "-q"]);
        git(&new, &["commit", "-q", "--allow-empty", "-m", "mine"]);
        assert_eq!(why(), [HeldWhy::Repository]);
        let said = open(&f.linked).in_the_way(&view(&f.linked), &to, None);
        let said = said.unwrap_err().to_string();
        assert!(said.contains("out of the way"), "{said}");
    }

    #[test]
    fn a_refused_advance_says_what_git_said_unless_the_index_lock_is_held_when_git_returns() {
        for lock_taken in [false, true] {
            let f = fixture();
            let c = open(&f.linked);
            let plan = c
                .plan_bring(
                    &view(&f.linked),
                    BringTo::Advance {
                        to: f.second.clone(),
                        warrant: crate::vcs::MoveWarrant::FastForward,
                    },
                )
                .unwrap();
            let lock = f
                .linked
                .join(git(&f.linked, &["rev-parse", "--git-path", "index.lock"]));
            let hooks = f
                .linked
                .join(git(&f.linked, &["rev-parse", "--git-path", "hooks"]));
            std::fs::create_dir_all(&hooks).unwrap();
            let hook = hooks.join("reference-transaction");
            let take = match lock_taken {
                true => format!("touch '{}'\n", lock.display()),
                false => String::new(),
            };
            std::fs::write(
                &hook,
                format!("#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\n{take}exit 1\n"),
            )
            .unwrap();
            #[cfg(unix)]
            std::fs::set_permissions(
                &hook,
                <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
            )
            .unwrap();

            let refused = c.bring(plan, None).unwrap_err();

            std::fs::remove_file(&hook).unwrap();
            let _ = std::fs::remove_file(&lock);
            let after = view(&f.linked);
            match lock_taken {
                false => {
                    let said = refused.to_string();
                    let is_gits = said.contains("aborted by") && said.contains("hook");
                    assert!(is_gits, "{said}");
                    assert!(after.interrupted.is_none(), "{after:?}");
                }
                true => {
                    assert_eq!(why(refused), Why::Interrupted);
                    assert!(after.interrupted.is_some(), "{after:?}");
                }
            }
        }
    }

    #[test]
    fn an_advance_to_a_commit_that_does_not_descend_refuses_not_fast_forward() {
        let f = fixture();
        std::fs::write(f.linked.join("b.txt"), "b-feat\n").unwrap();
        git(&f.linked, &["commit", "-q", "-am", "feat"]);
        let c = open(&f.linked);
        let refused = c
            .plan_bring(
                &view(&f.linked),
                BringTo::Advance {
                    to: f.second.clone(),
                    warrant: crate::vcs::MoveWarrant::FastForward,
                },
            )
            .unwrap_err();
        assert_eq!(why(refused), Why::NotFastForward);
    }

    #[test]
    fn a_switch_from_a_branch_with_no_commit_writes_the_branchs_files_and_holds_a_file_in_their_way(
    ) {
        let f = fixture();
        let unborn = f._tmp.path().join("unborn");
        std::fs::create_dir(&unborn).unwrap();
        git(&unborn, &["init", "-q", "--initial-branch=main"]);
        super::super::LineEndings::Verbatim.pin(&unborn);
        git(
            &unborn,
            &["fetch", "-q", f.home.to_str().unwrap(), "main:target"],
        );
        let c = open(&unborn);
        let to = || BringTo::Switch {
            branch: crate::vcs::FoundBranch::named(
                unborn.clone(),
                "target",
                f.second.clone().into(),
            ),
            departure: crate::alignment::Departure::granted(),
        };
        std::fs::write(unborn.join("a.txt"), "mine\n").unwrap();
        let held = c.plan_bring(&view(&unborn), to()).unwrap();
        let refused = c.bring(held, None).unwrap_err();
        assert!(
            matches!(&why(refused), Why::EditsHeld(held) if held.iter().any(|h| h.path == "a.txt")),
        );
        assert_eq!(
            std::fs::read_to_string(unborn.join("a.txt")).unwrap(),
            "mine\n"
        );
        std::fs::remove_file(unborn.join("a.txt")).unwrap();
        let plan = c.plan_bring(&view(&unborn), to()).unwrap();
        let brought = c.bring(plan, None).unwrap();
        assert_eq!(brought.view.on.branch().map(|b| b.as_str()), Some("target"));
        assert_eq!(brought.view.on.commit(), Some(&f.second));
        assert_eq!(
            std::fs::read_to_string(unborn.join("a.txt")).unwrap(),
            "a2\n"
        );
        assert!(brought.view.edits.is_empty(), "{:?}", brought.view.edits);
    }

    #[test]
    fn a_move_off_a_commit_only_the_record_under_its_key_keeps_writes_no_backup() {
        let f = fixture();
        git(&f.linked, &["checkout", "-q", "--detach"]);
        std::fs::write(f.linked.join("b.txt"), "replayed\n").unwrap();
        git(&f.linked, &["commit", "-q", "-am", "replayed"]);
        let replayed = id(&f.linked, "HEAD");
        let key = crate::vcs::RecordKey::Op {
            op: crate::op_state::OpId::new_now(),
            n: 1,
        };
        let to = crate::vcs::ResolvedRevisionId::from(f.first.clone());
        let backups = || git(&f.home, &["for-each-ref", "refs/rwv/backup/HEAD/"]);

        crate::alignment::Departure::of_move_off_recorded(
            &GitVcs,
            &crate::views::Views::new(),
            &f.linked,
            &to,
            &key,
        )
        .unwrap();
        let kept = backups();
        assert!(kept.contains(replayed.as_str()), "{kept}");
        for line in kept.lines() {
            let name = line.split_whitespace().last().unwrap();
            git(&f.home, &["update-ref", "-d", name]);
        }

        super::write_record(
            &f.linked,
            &key,
            &crate::vcs::Outcome::Integrated {
                tip: f.second.clone(),
                rewrites: crate::vcs::Rewrites {
                    map: Vec::new(),
                    written: Vec::new(),
                    superseded: vec![replayed.clone()],
                    complete: true,
                },
                derived_resolved: Vec::new(),
            },
        )
        .unwrap();
        crate::alignment::Departure::of_move_off_recorded(
            &GitVcs,
            &crate::views::Views::new(),
            &f.linked,
            &to,
            &key,
        )
        .unwrap();
        assert_eq!(backups(), "");
    }

    #[test]
    fn an_advance_off_a_kept_tip_moves_where_no_fast_forward_reaches_and_refuses_otherwise() {
        let f = fixture();
        std::fs::write(f.linked.join("b.txt"), "feat\n").unwrap();
        git(&f.linked, &["commit", "-q", "-am", "feat"]);
        let feat = id(&f.linked, "HEAD");
        let c = open(&f.linked);
        let to = |warrant| BringTo::Advance {
            to: f.second.clone(),
            warrant,
        };
        let not_forward = c
            .plan_bring(&view(&f.linked), to(crate::vcs::MoveWarrant::FastForward))
            .unwrap_err();
        assert_eq!(why(not_forward), Why::NotFastForward);
        let store = c.store();
        let (of_other, _) = store
            .keep(
                &crate::vcs::BackupSource::Branch(crate::vcs::RawRefName::new("feat")),
                &f.first,
                None,
            )
            .unwrap();
        let unkept = c
            .plan_bring(
                &view(&f.linked),
                to(crate::vcs::MoveWarrant::Kept(of_other)),
            )
            .unwrap_err();
        assert_eq!(why(unkept), Why::Moved);
        let (kept, _) = store
            .keep(
                &crate::vcs::BackupSource::Branch(crate::vcs::RawRefName::new("feat")),
                &feat,
                None,
            )
            .unwrap();
        std::fs::write(f.linked.join("a.txt"), "mine\n").unwrap();
        let held = c
            .plan_bring(
                &view(&f.linked),
                to(crate::vcs::MoveWarrant::Kept(kept.clone())),
            )
            .unwrap();
        let refused = c.bring(held, None).unwrap_err();
        assert!(matches!(why(refused), Why::EditsHeld(_)));
        assert_eq!(
            std::fs::read_to_string(f.linked.join("a.txt")).unwrap(),
            "mine\n"
        );
        git(&f.linked, &["checkout", "-q", "--", "a.txt"]);
        let plan = c
            .plan_bring(&view(&f.linked), to(crate::vcs::MoveWarrant::Kept(kept)))
            .unwrap();
        let brought = c.bring(plan, None).unwrap();
        assert_eq!(id(&f.linked, "feat"), f.second);
        assert_eq!(
            std::fs::read_to_string(f.linked.join("b.txt")).unwrap(),
            "b1\n"
        );
        assert!(brought.view.edits.is_empty(), "{:?}", brought.view.edits);
    }

    #[test]
    fn a_detach_stands_on_the_commit_and_a_switch_back_attaches() {
        let f = fixture();
        let c = open(&f.linked);
        let plan = c
            .plan_bring(
                &view(&f.linked),
                BringTo::Detach {
                    at: f.second.clone(),
                    departure: crate::alignment::Departure::granted(),
                },
            )
            .unwrap();
        let brought = c.bring(plan, None).unwrap();
        assert_eq!(
            brought.view.on,
            On::Detached {
                at: f.second.clone()
            }
        );
        let back = crate::vcs::FoundBranch::named(f.home.clone(), "feat", f.first.clone().into());
        let plan = c
            .plan_bring(
                &brought.view,
                BringTo::Switch {
                    branch: back,
                    departure: crate::alignment::Departure::granted(),
                },
            )
            .unwrap();
        let brought = c.bring(plan, None).unwrap();
        assert_eq!(brought.view.on.branch().map(|b| b.as_str()), Some("feat"));
        assert_eq!(
            std::fs::read_to_string(f.linked.join("a.txt")).unwrap(),
            "a1\n"
        );
    }

    fn head_index_and_reflog(dir: &Path) -> [(Vec<u8>, std::time::SystemTime); 3] {
        let git_dir = PathBuf::from(git(dir, &["rev-parse", "--absolute-git-dir"]));
        ["HEAD", "index", "logs/HEAD"].map(|f| {
            let path = git_dir.join(f);
            (
                std::fs::read(&path).unwrap(),
                std::fs::metadata(&path).unwrap().modified().unwrap(),
            )
        })
    }

    #[test]
    fn a_detach_where_the_checkout_already_stands_detached_writes_nothing() {
        let f = fixture();
        let c = open(&f.linked);
        let detach = |at: &CommitId| BringTo::Detach {
            at: at.clone(),
            departure: crate::alignment::Departure::granted(),
        };
        let plan = c.plan_bring(&view(&f.linked), detach(&f.first)).unwrap();
        let moved = c.bring(plan, None).unwrap();
        assert_eq!(
            moved.view.on,
            On::Detached {
                at: f.first.clone()
            }
        );
        let before = head_index_and_reflog(&f.linked);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let plan = c.plan_bring(&moved.view, detach(&f.first)).unwrap();
        c.bring(plan, None).unwrap();
        assert_eq!(head_index_and_reflog(&f.linked), before);
        let plan = c.plan_bring(&moved.view, detach(&f.second)).unwrap();
        c.bring(plan, None).unwrap();
        assert_ne!(head_index_and_reflog(&f.linked), before);
        assert_eq!(id(&f.linked, "HEAD"), f.second);
    }

    #[test]
    fn a_detach_at_the_commit_a_branch_stands_on_still_detaches() {
        let f = fixture();
        let c = open(&f.linked);
        let before = head_index_and_reflog(&f.linked);
        let plan = c
            .plan_bring(
                &view(&f.linked),
                BringTo::Detach {
                    at: f.first.clone(),
                    departure: crate::alignment::Departure::granted(),
                },
            )
            .unwrap();
        let brought = c.bring(plan, None).unwrap();
        assert_eq!(
            brought.view.on,
            On::Detached {
                at: f.first.clone()
            }
        );
        assert_ne!(head_index_and_reflog(&f.linked)[0].0, before[0].0);
    }

    #[test]
    fn a_detach_at_the_commit_it_stands_on_still_goes_through_git_while_the_index_holds_an_edit() {
        let f = fixture();
        git(&f.linked, &["switch", "-q", "--detach", f.first.as_str()]);
        git(&f.linked, &["rm", "-q", "--cached", "a.txt"]);
        let c = open(&f.linked);
        let before = head_index_and_reflog(&f.linked);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let plan = c
            .plan_bring(
                &view(&f.linked),
                BringTo::Detach {
                    at: f.first.clone(),
                    departure: crate::alignment::Departure::granted(),
                },
            )
            .unwrap();
        c.bring(plan, None).unwrap();
        assert_ne!(head_index_and_reflog(&f.linked)[1].1, before[1].1);
    }

    #[test]
    fn a_switch_to_the_branch_the_checkout_stands_on_at_its_tip_writes_nothing() {
        let f = fixture();
        let c = open(&f.linked);
        let before = head_index_and_reflog(&f.linked);
        let same = crate::vcs::FoundBranch::named(f.home.clone(), "feat", f.first.clone().into());
        let plan = c
            .plan_bring(
                &view(&f.linked),
                BringTo::Switch {
                    branch: same,
                    departure: crate::alignment::Departure::granted(),
                },
            )
            .unwrap();
        c.bring(plan, None).unwrap();
        assert_eq!(head_index_and_reflog(&f.linked), before);
    }

    #[test]
    fn a_switch_to_an_absent_branch_creates_it_at_its_start() {
        let f = fixture();
        let c = open(&f.linked);
        let new = crate::vcs::FoundBranch::named(f.home.clone(), "fresh", f.second.clone().into());
        let plan = c
            .plan_bring(
                &view(&f.linked),
                BringTo::Switch {
                    branch: new,
                    departure: crate::alignment::Departure::granted(),
                },
            )
            .unwrap();
        let brought = c.bring(plan, None).unwrap();
        assert_eq!(brought.view.on.branch().map(|b| b.as_str()), Some("fresh"));
        assert_eq!(brought.view.on.commit(), Some(&f.second));
    }

    #[test]
    fn a_set_aside_keeps_the_edits_in_a_backup_and_brings_the_checkout_up() {
        let f = fixture();
        std::fs::write(f.linked.join("a.txt"), "mine\n").unwrap();
        std::fs::write(f.linked.join("b.txt"), "b-mine\n").unwrap();
        let seen = behind(&f);
        let c = open(&f.linked);
        let plan = c
            .plan_bring(
                &seen,
                BringTo::BranchTip {
                    edits: EditsPolicy::SetAside,
                },
            )
            .unwrap();
        let brought = c
            .bring(plan, None)
            .unwrap_or_else(|e| panic!("{e:#}: {:?}", view(&f.linked).interrupted));
        let EditsOutcome::SetAside { backup } = &brought.edits else {
            panic!("{:?}", brought.edits);
        };
        assert!(backup.as_str().contains("set-aside-"), "{backup}");
        assert_eq!(brought.view.standing, Standing::Current { recorded: true });
        assert_eq!(
            std::fs::read_to_string(f.linked.join("a.txt")).unwrap(),
            "a2\n"
        );
        assert_eq!(
            std::fs::read_to_string(f.linked.join("b.txt")).unwrap(),
            "b-mine\n",
            "an edit on a path the bring does not write stays an edit"
        );
        let kept = git(
            &f.home,
            &[
                "show",
                &format!("refs/rwv/backup/{}:a.txt", backup.as_str()),
            ],
        );
        assert_eq!(kept, "mine");
        let private = PathBuf::from(git(&f.linked, &["rev-parse", "--absolute-git-dir"]));
        assert!(super::super::checkout_record::read(&private)
            .unwrap()
            .is_some());
    }

    #[test]
    fn a_commit_of_paths_commits_their_next_commit_versions_and_leaves_no_marker() {
        let f = fixture();
        std::fs::write(f.linked.join("b.txt"), "b2\n").unwrap();
        git(&f.linked, &["add", "b.txt"]);
        std::fs::write(f.linked.join("b.txt"), "b3\n").unwrap();
        std::fs::write(f.linked.join("c.txt"), "c\n").unwrap();
        let c = open(&f.linked);
        let committed = c
            .commit(
                &view(&f.linked),
                CommitWhat::Paths(vec!["b.txt".to_owned()]),
                "b",
                &[],
                None,
            )
            .unwrap();
        assert_eq!(id(&f.linked, "HEAD^"), f.first);
        assert_eq!(git(&f.linked, &["show", "HEAD:b.txt"]), "b2");
        assert_eq!(committed.view.on.commit(), committed.id.as_ref());
        assert!(committed.view.interrupted.is_none());
        assert!(committed.view.edits.iter().any(|e| e.path == "c.txt"));
    }

    #[test]
    fn a_commit_planned_on_a_tip_that_moved_refuses_moved() {
        let f = fixture();
        let seen = view(&f.linked);
        std::fs::write(f.linked.join("b.txt"), "b2\n").unwrap();
        git(&f.linked, &["commit", "-q", "-am", "racing"]);
        std::fs::write(f.linked.join("b.txt"), "b3\n").unwrap();
        let refused = open(&f.linked)
            .commit(&seen, CommitWhat::AllEdits, "late", &[], None)
            .unwrap_err();
        assert_eq!(why(refused), Why::Moved);
    }

    fn private(dir: &Path) -> PathBuf {
        PathBuf::from(git(dir, &["rev-parse", "--absolute-git-dir"]))
    }

    #[test]
    fn a_bring_up_cut_short_after_its_files_reads_interrupted_and_recover_finishes_it() {
        let f = fixture();
        let seen = behind(&f);
        let at = super::At {
            dir: &f.linked,
            private_dir: &private(&f.linked),
            common_dir: &f.home.join(".git"),
        };
        {
            let (mut bracket, _) =
                Bracket::open(&f.linked, at.private_dir, &seen, || at.view(), |_, _| true).unwrap();
            bracket
                .mark(Marker::new(
                    Operation::BringUp,
                    None,
                    Standpoint::of(&seen),
                    Intent::BringUp {
                        files_at: f.first.clone(),
                        tip: f.second.clone(),
                        paths: vec!["a.txt".to_owned()],
                    },
                ))
                .unwrap();
            super::super::refresh_paths_if_left(
                &f.linked,
                &f.first,
                &f.second,
                &["a.txt".to_owned()],
                crate::vcs::RefreshScope::FilesOnly,
            )
            .unwrap();
        }
        let cut = view(&f.linked);
        let interrupted = cut
            .interrupted
            .clone()
            .expect("the marker reads interrupted");
        assert_eq!(interrupted.operation, Operation::BringUp);
        assert!(cut.busy.is_none());
        let c = open(&f.linked);
        assert_eq!(
            why(c
                .plan_bring(
                    &cut,
                    BringTo::BranchTip {
                        edits: EditsPolicy::Refuse
                    }
                )
                .unwrap_err()),
            Why::Interrupted
        );
        let recovered = c.recover(&cut, RecoverHow::Resolve).unwrap();
        let Recovered::Finished { view, kept, .. } = recovered else {
            panic!("{recovered:?}");
        };
        assert!(kept.is_empty());
        assert_eq!(view.standing, Standing::Current { recorded: true });
        assert!(view.edits.is_empty(), "{:?}", view.edits);
        assert!(view.interrupted.is_none());
    }

    #[test]
    fn a_finish_keeps_a_path_edited_after_the_kill_and_writes_only_what_stands_at_the_start() {
        let f = fixture();
        let seen = behind(&f);
        let at = super::At {
            dir: &f.linked,
            private_dir: &private(&f.linked),
            common_dir: &f.home.join(".git"),
        };
        {
            let (mut bracket, _) =
                Bracket::open(&f.linked, at.private_dir, &seen, || at.view(), |_, _| true).unwrap();
            bracket
                .mark(Marker::new(
                    Operation::BringUp,
                    None,
                    Standpoint::of(&seen),
                    Intent::BringUp {
                        files_at: f.first.clone(),
                        tip: f.second.clone(),
                        paths: vec!["a.txt".to_owned()],
                    },
                ))
                .unwrap();
        }
        std::fs::write(f.linked.join("a.txt"), "typed after the kill\n").unwrap();
        let cut = view(&f.linked);
        let recovered = open(&f.linked).recover(&cut, RecoverHow::Resolve).unwrap();
        let Recovered::Finished { kept, .. } = recovered else {
            panic!("{recovered:?}");
        };
        assert_eq!(
            kept.len(),
            1,
            "the finish keeps the state it would not write"
        );
        assert_eq!(
            std::fs::read_to_string(f.linked.join("a.txt")).unwrap(),
            "typed after the kill\n"
        );
    }

    #[test]
    fn a_refusal_over_a_dead_writers_marker_reads_it_interrupted_not_held_by_the_refuser() {
        let f = fixture();
        let seen = view(&f.linked);
        let at = super::At {
            dir: &f.linked,
            private_dir: &private(&f.linked),
            common_dir: &f.home.join(".git"),
        };
        {
            let (mut bracket, _) =
                Bracket::open(&f.linked, at.private_dir, &seen, || at.view(), |_, _| true).unwrap();
            bracket
                .mark(Marker::new(
                    Operation::Commit,
                    None,
                    Standpoint::of(&seen),
                    Intent::Commit {
                        parent: Some(f.first.clone()),
                        tree: "0".repeat(40),
                        message: "cut".to_owned(),
                    },
                ))
                .unwrap();
        }

        let refused = Bracket::open(&f.linked, at.private_dir, &seen, || at.view(), |_, _| true)
            .map(|_| ())
            .unwrap_err();

        let VcsError::Refused { refusal, .. } = refused else {
            panic!("not a refusal");
        };
        assert_eq!(refusal.why, Why::Interrupted);
        let Some(crate::vcs::Now::Checkout(now)) = refusal.now else {
            panic!("no view");
        };
        assert_eq!(now.busy, None);
        assert!(now.interrupted.is_some());
        assert_eq!(view(&f.linked).busy, None);
    }

    #[test]
    fn a_commit_killed_after_git_committed_is_recognised_by_its_marker_and_finished() {
        let f = fixture();
        let seen = view(&f.linked);
        std::fs::write(f.linked.join("b.txt"), "b2\n").unwrap();
        let at = super::At {
            dir: &f.linked,
            private_dir: &private(&f.linked),
            common_dir: &f.home.join(".git"),
        };
        {
            let (mut bracket, _) =
                Bracket::open(&f.linked, at.private_dir, &seen, || at.view(), |_, _| true).unwrap();
            git(&f.linked, &["add", "b.txt"]);
            let tree = git(&f.linked, &["write-tree"]);
            bracket
                .mark(Marker::new(
                    Operation::Commit,
                    None,
                    Standpoint::of(&seen),
                    Intent::Commit {
                        parent: Some(f.first.clone()),
                        tree,
                        message: "made".to_owned(),
                    },
                ))
                .unwrap();
            git(&f.linked, &["commit", "-q", "-m", "made"]);
        }
        let cut = view(&f.linked);
        let recovered = open(&f.linked).recover(&cut, RecoverHow::Resolve).unwrap();
        assert!(
            matches!(recovered, Recovered::Finished { .. }),
            "{recovered:?}"
        );
        assert!(recovered.view().interrupted.is_none());
    }

    /// `recover` decides from the marker it reads under its own hold, so a
    /// view read while the writer still held the checkout, which shows it
    /// busy and not interrupted, is no reason to refuse once the writer is
    /// gone.
    #[test]
    fn recover_given_a_view_read_while_the_writer_held_the_checkout_finishes_it() {
        let f = fixture();
        let seen = view(&f.linked);
        std::fs::write(f.linked.join("b.txt"), "b2\n").unwrap();
        let at = super::At {
            dir: &f.linked,
            private_dir: &private(&f.linked),
            common_dir: &f.home.join(".git"),
        };
        {
            let (mut bracket, _) =
                Bracket::open(&f.linked, at.private_dir, &seen, || at.view(), |_, _| true).unwrap();
            git(&f.linked, &["add", "b.txt"]);
            let tree = git(&f.linked, &["write-tree"]);
            bracket
                .mark(Marker::new(
                    Operation::Commit,
                    None,
                    Standpoint::of(&seen),
                    Intent::Commit {
                        parent: Some(f.first.clone()),
                        tree,
                        message: "made".to_owned(),
                    },
                ))
                .unwrap();
            git(&f.linked, &["commit", "-q", "-m", "made"]);
        }
        let mut during = view(&f.linked);
        during.interrupted = None;
        during.busy = Some(crate::vcs::Busy {
            by: crate::vcs::BusyBy::Rwv {
                operation: Operation::Commit,
                holder: crate::vcs::Holder {
                    pid: std::process::id(),
                    host: String::new(),
                    reachable: true,
                },
            },
            since: None,
            mark: None,
        });
        let recovered = open(&f.linked)
            .recover(&during, RecoverHow::Resolve)
            .unwrap();
        assert!(
            matches!(recovered, Recovered::Finished { .. }),
            "{recovered:?}"
        );
    }

    #[test]
    fn a_commit_whose_tree_a_hook_changed_is_not_recognised_and_abandon_keeps_it() {
        let f = fixture();
        let seen = view(&f.linked);
        let at = super::At {
            dir: &f.linked,
            private_dir: &private(&f.linked),
            common_dir: &f.home.join(".git"),
        };
        {
            let (mut bracket, _) =
                Bracket::open(&f.linked, at.private_dir, &seen, || at.view(), |_, _| true).unwrap();
            bracket
                .mark(Marker::new(
                    Operation::Commit,
                    None,
                    Standpoint::of(&seen),
                    Intent::Commit {
                        parent: Some(f.first.clone()),
                        tree: "0".repeat(40),
                        message: "made".to_owned(),
                    },
                ))
                .unwrap();
            std::fs::write(f.linked.join("b.txt"), "b2\n").unwrap();
            git(&f.linked, &["commit", "-q", "-am", "made"]);
        }
        let cut = view(&f.linked);
        let c = open(&f.linked);
        assert_eq!(
            why(c.recover(&cut, RecoverHow::Resolve).unwrap_err()),
            Why::Moved
        );
        let made = id(&f.linked, "HEAD");
        let abandoned = c.recover(&view(&f.linked), RecoverHow::Abandon).unwrap();
        assert!(matches!(abandoned, Recovered::Abandoned { .. }));
        assert_eq!(id(&f.linked, "HEAD"), made, "the commit stands either way");
        assert!(abandoned.view().interrupted.is_none());
    }

    #[test]
    fn a_write_reads_its_own_hold_and_marker_as_neither_busy_nor_interrupted() {
        let f = fixture();
        let seen = view(&f.linked);
        let at = super::At {
            dir: &f.linked,
            private_dir: &private(&f.linked),
            common_dir: &f.home.join(".git"),
        };
        let (mut bracket, _) =
            Bracket::open(&f.linked, at.private_dir, &seen, || at.view(), |_, _| true).unwrap();
        bracket
            .mark(Marker::new(
                Operation::Advance,
                None,
                Standpoint::of(&seen),
                Intent::Advance {
                    branch: crate::vcs::RawRefName::new("feat"),
                    from: f.first.clone(),
                    to: f.second.clone(),
                },
            ))
            .unwrap();
        let during = view(&f.linked);
        assert!(during.interrupted.is_none());
        assert!(during.busy.is_none(), "the write's own hold reads busy");
        bracket.unmark().unwrap();
        assert!(view(&f.linked).busy.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_git_whose_naming_fails_never_runs_git() {
        let f = fixture();
        let seen = view(&f.linked);
        let at = super::At {
            dir: &f.linked,
            private_dir: &private(&f.linked),
            common_dir: &f.home.join(".git"),
        };
        let (mut bracket, _) =
            Bracket::open(&f.linked, at.private_dir, &seen, || at.view(), |_, _| true).unwrap();
        bracket
            .mark(Marker::new(
                Operation::Advance,
                None,
                Standpoint::of(&seen),
                Intent::Advance {
                    branch: crate::vcs::RawRefName::new("feat"),
                    from: f.first.clone(),
                    to: f.second.clone(),
                },
            ))
            .unwrap();
        let before = crate::durable_file::SYNCS.with(|n| n.get());
        let out = bracket
            .git(["update-ref", "refs/heads/probe", f.first.as_str()])
            .unwrap();
        assert!(out.status.success());
        assert_eq!(
            crate::durable_file::SYNCS.with(|n| n.get()) - before,
            1,
            "a git step forces the bytes of the marker naming its group and nothing else"
        );
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let on_disk: Marker =
                serde_json::from_slice(&std::fs::read(at.private_dir.join("rwv-marker")).unwrap())
                    .unwrap();
            assert!(on_disk.group.is_some() && on_disk.group_born.is_some());
        }
        assert!(
            bracket.marker().unwrap().group.is_none(),
            "cleared after exit"
        );
        git(&f.home, &["update-ref", "-d", "refs/heads/probe"]);
        std::fs::remove_file(at.private_dir.join("rwv-marker")).unwrap();
        let blocked = <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o500);
        std::fs::set_permissions(at.private_dir, blocked).unwrap();
        let run = bracket.git(["update-ref", "refs/heads/probe", f.first.as_str()]);
        std::fs::set_permissions(
            at.private_dir,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        assert!(run.is_err(), "the marker could not name the group");
        assert!(
            git(&f.home, &["for-each-ref", "refs/heads/probe"]).is_empty(),
            "git ran although the marker never named it"
        );
    }

    #[test]
    fn a_bring_up_over_a_file_the_move_turns_into_a_directory_writes_it_whole() {
        let f = fixture();
        std::fs::remove_file(f.home.join("b.txt")).unwrap();
        std::fs::create_dir(f.home.join("b.txt")).unwrap();
        std::fs::write(f.home.join("b.txt/inner.txt"), "inner\n").unwrap();
        git(&f.home, &["add", "-A"]);
        git(&f.home, &["commit", "-q", "-m", "dir"]);
        let third = id(&f.home, "HEAD");
        git(&f.home, &["update-ref", "refs/heads/feat", third.as_str()]);
        let seen = view(&f.linked);
        let c = open(&f.linked);
        let plan = c
            .plan_bring(
                &seen,
                BringTo::BranchTip {
                    edits: EditsPolicy::Refuse,
                },
            )
            .unwrap();
        assert!(plan.held.is_empty(), "{:?}", plan.held);
        let brought = c
            .bring(plan, None)
            .unwrap_or_else(|e| panic!("{e:#}: {:?}", view(&f.linked).interrupted));
        assert!(brought.view.edits.is_empty(), "{:?}", brought.view.edits);
        assert_eq!(
            std::fs::read_to_string(f.linked.join("b.txt/inner.txt")).unwrap(),
            "inner\n"
        );
    }

    fn set_back(f: &Fixture) {
        git(&f.linked, &["switch", "-q", "--detach", f.first.as_str()]);
        git(
            &f.home,
            &["update-ref", "refs/heads/feat", f.second.as_str()],
        );
        super::super::checkout_record::write(
            &private(&f.linked),
            &super::super::checkout_record::CheckoutRecord {
                id: crate::vcs::RecordId(7),
                stop: Some(super::super::checkout_record::StoredHold::SetBack {
                    branch: crate::vcs::RawRefName::new("feat"),
                }),
                body: super::super::checkout_record::RecordBody::SetAside {
                    backup: super::super::backup::BackupRef {
                        name: String::new(),
                        commit: f.first.as_str().to_owned(),
                    },
                    stands_on: f.first.clone(),
                },
            },
        )
        .unwrap();
    }

    #[test]
    fn a_set_aside_from_a_set_back_checkout_attaches_it_to_its_branch_and_releases_the_record() {
        let f = fixture();
        set_back(&f);
        std::fs::write(f.linked.join("a.txt"), "mine\n").unwrap();
        let c = open(&f.linked);
        let plan = c
            .plan_bring(
                &view(&f.linked),
                BringTo::BranchTip {
                    edits: EditsPolicy::SetAside,
                },
            )
            .unwrap();
        let brought = c
            .bring(plan, None)
            .unwrap_or_else(|e| panic!("{e:#}: {:?}", view(&f.linked).interrupted));
        assert_eq!(brought.view.on.branch().map(|b| b.as_str()), Some("feat"));
        assert_eq!(brought.view.on.commit(), Some(&f.second));
        assert!(brought.view.edits.is_empty(), "{:?}", brought.view.edits);
        let EditsOutcome::SetAside { backup } = &brought.edits else {
            panic!("{:?}", brought.edits);
        };
        assert_eq!(
            git(
                &f.home,
                &[
                    "show",
                    &format!("refs/rwv/backup/{}:a.txt", backup.as_str())
                ]
            ),
            "mine"
        );
        let record = super::super::checkout_record::read(&private(&f.linked)).unwrap();
        assert!(
            !matches!(
                record.and_then(|r| r.stop),
                Some(super::super::checkout_record::StoredHold::SetBack { .. })
            ),
            "the set-back record is released"
        );
    }

    #[test]
    fn a_bring_up_from_a_set_back_checkout_attaches_it_carrying_an_edit_the_move_does_not_touch() {
        let f = fixture();
        set_back(&f);
        std::fs::write(f.linked.join("b.txt"), "b-mine\n").unwrap();
        let c = open(&f.linked);
        let plan = c
            .plan_bring(
                &view(&f.linked),
                BringTo::BranchTip {
                    edits: EditsPolicy::Refuse,
                },
            )
            .unwrap();
        assert!(plan.held.is_empty(), "{:?}", plan.held);
        let brought = c.bring(plan, None).unwrap();
        assert_eq!(brought.view.on.branch().map(|b| b.as_str()), Some("feat"));
        assert_eq!(
            std::fs::read_to_string(f.linked.join("b.txt")).unwrap(),
            "b-mine\n"
        );
        assert_eq!(
            std::fs::read_to_string(f.linked.join("a.txt")).unwrap(),
            "a2\n"
        );
        assert!(super::super::checkout_record::read(&private(&f.linked))
            .unwrap()
            .is_none());
    }
}
