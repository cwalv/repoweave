//! Edits standing over a branch that moved under the checkout, carried onto
//! its tip or set aside. HEAD stays on the branch throughout, and its log
//! says where the files stand, so between two writes the checkout reads as
//! one whose branch moved on without it.

use super::unfinished::{brought_to, release_record, Kind, WholeWrite};
use super::whole::{self, Beside};
use super::JjCheckout;
use crate::git::shared::carry_plan::{
    self, kept_only_in_backup, parse_path_line, path_line, plan_paths, CarryDone, Entry, Merged,
    PlannedPath, Staged, Trees, PLAN_SUBJECT, SAID_FILE,
};
use crate::git::shared::checkout_record::{self, CheckoutRecord, RecordBody, StoredHold};
use crate::git::shared::restore_backup::{checkouts, put, Blob, Rec, State};
use crate::git::shared::{seam_conflict_kind, BackupRef, DERIVED_CONTENT_DRIVER_NAME};
use crate::jj::change::Stand;
use crate::jj::engine::{self, Session};
use crate::jj::integrate::{paths_with_driver, resolve_derived, AsGit, At, Side};
use crate::jj::present::merges::Left;
use crate::jj::present::names::Names;
use crate::jj::present::{blobs, head, index, sparse, status, unsettled};
use crate::jj::three::{self, Settled};
use crate::jj::{failed, gix_at, oid, recording, records, OrFailed};
use crate::vcs::{
    BackupName, BackupSource, BringPlan, BringTo, Brought, Carried, CheckoutView, CommitId,
    Conflict, ConflictKind, EditKind, EditsOutcome, EditsPolicy, Effect, Held, HeldWhy, Hold,
    KeptVersion, On, RawRefName, RecordKey, RestorePointMark, Resumed, Standing, VcsError, Version,
    Why,
};
use gix::index::entry::Mode;
use jj_lib::conflict_labels::ConflictLabels;
use jj_lib::conflicts::{
    materialize_merge_result_to_bytes, ConflictMarkerStyle, ConflictMaterializeOptions,
};
use jj_lib::merge::Merge;
use jj_lib::repo::Repo as _;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Where a carry stands once its files are written.
pub(super) enum Onward {
    Done,
    /// The branch moved again meanwhile, and nothing is conflicted.
    MovedOn,
    Held(StoredHold),
}

struct Planned {
    onto: CommitId,
    plan: CommitId,
    paths: Vec<PlannedPath>,
    held: Vec<Held>,
    now: State,
    target: State,
}

/// The commit a carry starts from, and the branch it ends on.
struct Start {
    branch: RawRefName,
    from: CommitId,
    /// Set back: HEAD stands detached at `from`, off `branch`.
    set_back: bool,
}

/// The branch a checkout set back stands detached off.
fn set_back_of(seen: &CheckoutView) -> Option<RawRefName> {
    let stopped = seen.stopped.as_ref()?;
    match (&seen.on, &stopped.hold) {
        (On::Detached { .. }, Some(Hold::SetBack)) => stopped.moves_when_done.clone(),
        _ => None,
    }
}

fn entry_map(entries: index::Entries) -> BTreeMap<String, Entry> {
    entries
        .into_iter()
        .map(|(path, entry)| (path, planned_entry(whole::blob(entry))))
        .collect()
}

fn planned_entry((mode, oid): Blob) -> Entry {
    Entry { mode, oid }
}

fn blob_of(entry: &Entry) -> Blob {
    (entry.mode.clone(), entry.oid.clone())
}

/// The commits edits are merged between: the one they were made on, the one
/// `onto` stands on, and the one whose attributes say how files merge.
pub(super) struct Between<'c> {
    pub(super) made_on: &'c CommitId,
    pub(super) stands_on: Option<&'c CommitId>,
    pub(super) declared_in: &'c CommitId,
}

/// `edits`, made on `from`, merged onto `onto`; the branch is the first side,
/// so content a tool derives keeps its version.
pub(super) fn merge_onto(
    session: &Session,
    between: &Between<'_>,
    [from, onto, edits]: [gix::ObjectId; 3],
    refused: impl Fn(&CommitId, &BTreeSet<String>) -> VcsError,
) -> Result<Merged, VcsError> {
    if onto == from {
        return Ok(Merged {
            tree: edits.to_hex().to_string(),
            stages: BTreeMap::new(),
            conflict_types: BTreeMap::new(),
            beside: String::new(),
        });
    }
    let git = &session.git;
    let declared_in = between.declared_in;
    let edited = blobs::changes(git, Some(from), edits)?.into_iter();
    let edited: BTreeSet<String> = edited.map(|(path, ..)| path).collect();
    let commits: Vec<&CommitId> = [between.made_on]
        .into_iter()
        .chain(between.stands_on)
        .collect();
    let apart = match unsettled::apart(git, &edited, &commits)? {
        Ok(apart) => apart,
        Err((at, met)) => return Err(refused(&at, &met)),
    };
    let terms = [onto, from, edits].map(|id| Settled::by_git(session, id, &apart));
    let labels = [
        "the branch",
        "the commit the edits were made on",
        "the edits",
    ];
    let merged = three::merge(
        terms.each_ref(),
        labels.map(str::to_owned),
        "carry the edits",
    )?;
    let AsGit {
        tree, stop, said, ..
    } = resolve_derived(
        session,
        merged,
        terms.each_ref(),
        labels,
        declared_in,
        |driver| (driver == DERIVED_CONTENT_DRIVER_NAME).then_some(Side::Ours),
    )?;
    let (files, conflicts, left) = match stop {
        Some(stop) => (stop.tree, stop.stages, stop.left),
        None => (
            engine::tree_id(&tree).expect("a clean merge is one tree"),
            BTreeMap::new(),
            BTreeMap::new(),
        ),
    };
    let mut files = index::entries_of_tree(git, files)?;
    let mut stages = BTreeMap::new();
    let mut conflict_types = BTreeMap::new();
    for (path, sides) in conflicts {
        let (file, kind) = match left.get(&path) {
            Some(Left { file, kind }) => (*file, *kind),
            None => (Some(in_text(session, &sides, labels)?), "contents"),
        };
        index::set(&mut files, &path, file);
        conflict_types.insert(path.clone(), vec![format!("CONFLICT ({kind})")]);
        let staged = (1u8..)
            .zip(sides)
            .filter_map(|(stage, side)| {
                let entry = planned_entry(whole::blob(side?));
                Some(Staged { stage, entry })
            })
            .collect();
        stages.insert(path, staged);
    }
    Ok(Merged {
        tree: index::write_tree(git, &files)?.to_hex().to_string(),
        stages,
        conflict_types,
        beside: said,
    })
}

fn in_text(
    session: &Session,
    [base, ours, theirs]: &index::Stages,
    [ours_label, base_label, theirs_label]: [&str; 3],
) -> Result<(Mode, gix::ObjectId), VcsError> {
    let git = &session.git;
    let text = |side: &Option<(Mode, gix::ObjectId)>| match side {
        Some((_, id)) => index::text(git, *id),
        None => Ok(Vec::new()),
    };
    let sides = vec![text(ours)?, text(base)?, text(theirs)?];
    let text = materialize_merge_result_to_bytes(
        &Merge::from_vec(sides),
        &ConflictLabels::from_vec(
            [ours_label, base_label, theirs_label]
                .map(str::to_owned)
                .to_vec(),
        ),
        &ConflictMaterializeOptions {
            marker_style: ConflictMarkerStyle::Git,
            marker_len: None,
            merge: session.repo.store().merge_options().clone(),
        },
    );
    let mode = |side: &Option<(Mode, gix::ObjectId)>| side.map(|(mode, _)| mode);
    let mode = match mode(base) == mode(ours) {
        true => mode(theirs),
        false => mode(ours),
    };
    let id = git.write_blob(&text).or_failed("store a conflict")?;
    Ok((mode.unwrap_or(Mode::FILE), id.detach()))
}

/// Another checkout of the store that has `branch` out, or is replaying or
/// bisecting it.
fn in_use_elsewhere(at: &At<'_>, branch: &RawRefName) -> Option<PathBuf> {
    let full = format!("{}{branch}", head::HEADS);
    checkouts(at.common_dir)
        .into_iter()
        .filter(|(_, private)| {
            !crate::path_spelling::CanonicalPath::of(private).same_directory(at.private_dir)
        })
        .find(|(_, private)| {
            let read = |name: &str| std::fs::read_to_string(private.join(name)).ok();
            let names = |text: String| {
                let text = text.trim();
                text == full || text == branch.as_str()
            };
            head::head_text(private)
                .is_ok_and(|text| head::symbolic(&text).as_ref() == Some(branch))
                || [
                    "rebase-merge/head-name",
                    "rebase-apply/head-name",
                    "BISECT_START",
                ]
                .into_iter()
                .filter_map(read)
                .any(names)
        })
        .map(|(dir, _)| dir)
}

/// Merge the files and the next commit, as they stand over `from`, each onto
/// the tip of `branch`. Writes only objects no ref names.
fn plan_with_nothing_staged_as_at_the_tip(
    at: &At<'_>,
    seen: &CheckoutView,
    branch: &RawRefName,
    from: &CommitId,
) -> Result<Planned, VcsError> {
    let unresolved = seen.unresolved_paths();
    if !unresolved.is_empty() {
        let why = HeldWhy::Unresolved;
        let held = unresolved.into_iter().map(|path| Held { path, why });
        return Err(at.refused(Why::EditsHeld(held.collect()), seen));
    }
    let Some(onto) = head::tip(&gix_at(at.dir)?, &format!("{}{branch}", head::HEADS))? else {
        return Err(at.refused(Why::Moved, seen));
    };
    if let Some(elsewhere) = in_use_elsewhere(at, branch) {
        return Err(at.refused(Why::HeldBy(elsewhere), seen));
    }
    let session = Session::open(at.dir)?;
    let git = &session.git;
    unsettled::refuse_somebodys(git, Some(from), Some(&onto))?;
    let now = whole::now(git)?;
    let next: BTreeMap<String, Blob> = whole::next_commit(&now)
        .map(|(path, blob)| (path.clone(), blob.clone()))
        .collect();
    let work: BTreeMap<String, Blob> = now
        .files
        .iter()
        .filter(|(path, _)| next.contains_key(*path))
        .map(|(path, blob)| (path.clone(), blob.clone()))
        .collect();
    let tree = |of: &CommitId| -> Result<gix::ObjectId, VcsError> {
        let commit = git.find_commit(oid(of)).or_failed("read a commit")?;
        Ok(commit.tree_id().or_failed("read a commit")?.detach())
    };
    let (from_tree, onto_tree) = (tree(from)?, tree(&onto)?);
    let (work_tree, next_tree) = (whole::tree_of(git, &work)?, whole::tree_of(git, &next)?);
    let between = Between {
        made_on: from,
        stands_on: Some(&onto),
        declared_in: &onto,
    };
    let merged = |edits| {
        let refused = |_: &CommitId, met: &BTreeSet<String>| {
            unsettled::edits_refused(git, at.dir, (Some(from), Some(&onto)), met)
        };
        merge_onto(&session, &between, [from_tree, onto_tree, edits], refused)
    };
    let (work_merge, index_merge) = (merged(work_tree)?, merged(next_tree)?);
    let listed = |tree: &str| -> Result<BTreeMap<String, Entry>, VcsError> {
        let id = gix::ObjectId::from_hex(tree.as_bytes()).or_failed("read a tree")?;
        Ok(entry_map(index::entries_of_tree(git, id)?))
    };
    let planned = |files: BTreeMap<String, Blob>| -> BTreeMap<String, Entry> {
        let files = files.into_iter();
        files.map(|(p, blob)| (p, planned_entry(blob))).collect()
    };
    let trees = Trees {
        from: entry_map(index::entries_of_tree(git, from_tree)?),
        onto: entry_map(index::entries_of_tree(git, onto_tree)?),
        index: planned(next),
        work: planned(work),
        merged_index: listed(&index_merge.tree)?,
        merged_work: listed(&work_merge.tree)?,
    };
    let mut paths = plan_paths(&trees, &work_merge, &index_merge);
    let named = paths.iter().map(|p| p.path.clone()).collect();
    let derived: Vec<String> = paths_with_driver(git, &onto, named)?
        .into_iter()
        .filter(|(_, driver)| driver == DERIVED_CONTENT_DRIVER_NAME)
        .map(|(path, _)| path)
        .collect();
    let named: Vec<String> = paths.iter().map(|p| p.path.clone()).collect();
    let outside = sparse::outside(git, &index::open(git)?, &named)?;
    for path in &mut paths {
        path.derived = derived.contains(&path.path);
        let left_out = outside.contains(&path.path) && !sparse::stands(at.dir, &path.path);
        path.has_file = !(left_out && path.conflict.is_none())
            && ![&path.before_file, &path.file_target]
                .into_iter()
                .flatten()
                .any(|entry| entry.mode == format!("{:06o}", Mode::COMMIT.bits()));
        path.kept_only_in_backup = kept_only_in_backup(path, &trees);
    }
    let read = status::uncompared(git, &named)?;
    let uncompared: Vec<String> = read.assumed.into_iter().chain(read.skipped).collect();
    let mut held = held(at.dir, &uncompared, &paths, &trees);
    let mut target = now.clone();
    let mut next_target = trees.index.clone();
    for path in &paths {
        let rec = match &path.index_target.entries()[..] {
            [] => None,
            [Staged { stage: 0, entry }] => Some(Rec::Entry(blob_of(entry))),
            stages => {
                let mut sides = [None, None, None];
                for Staged { stage, entry } in stages {
                    sides[usize::from(*stage) - 1] = Some(blob_of(entry));
                }
                Some(Rec::Stages(sides))
            }
        };
        if path.conflict.is_none() {
            let merged = trees.merged_index.get(&path.path);
            put(&mut next_target, &path.path, merged);
        }
        put(&mut target.recs, &path.path, rec.as_ref());
        if path.has_file {
            let file = path.file_target.as_ref().map(blob_of);
            put(&mut target.files, &path.path, file.as_ref());
        }
    }
    whole::refuse_unhonored(git, &now, &target)?;
    for way in whole::in_the_way(at.dir, &now, &target) {
        if !held.iter().any(|h| h.path == way.path) {
            held.push(way);
        }
    }
    let snapshots = [work_tree, next_tree];
    let merged = [
        ("index", tree_of_entries(git, &next_target)?),
        ("work", id_of(&work_merge.tree)?),
    ];
    let said = format!("{}{}", work_merge.beside, index_merge.beside);
    let ends = (branch, from, &onto);
    let plan = record_plan(git, ends, snapshots, merged, (&paths, &said))?;
    Ok(Planned {
        onto,
        plan,
        paths,
        held,
        now,
        target,
    })
}

fn id_of(tree: &str) -> Result<gix::ObjectId, VcsError> {
    gix::ObjectId::from_hex(tree.as_bytes()).or_failed("read a tree")
}

fn tree_of_entries(
    git: &gix::Repository,
    files: &BTreeMap<String, Entry>,
) -> Result<gix::ObjectId, VcsError> {
    let files: BTreeMap<String, Blob> =
        files.iter().map(|(p, e)| (p.clone(), blob_of(e))).collect();
    whole::tree_of(git, &files)
}

/// The planned paths a carry would not write as planned.
fn held(dir: &Path, uncompared: &[String], paths: &[PlannedPath], trees: &Trees) -> Vec<Held> {
    let names = Names::new(dir, trees.index.keys());
    paths
        .iter()
        .filter_map(|p| {
            let written = p.has_file && p.file_target.is_some();
            let blocked = written
                && !trees.index.contains_key(&p.path)
                && !names.strangers(&p.path).is_empty();
            let why = match (uncompared.contains(&p.path), blocked) {
                (true, _) => HeldWhy::NotCompared,
                (false, true) => HeldWhy::InTheWay,
                (false, false) => return None,
            };
            let path = p.path.clone();
            Some(Held { path, why })
        })
        .collect()
}

/// The plan as a commit, dated by the tip it carries onto: the same edits
/// over the same move plan the same commit, so a run again finds the restore
/// point the first one kept.
fn record_plan(
    git: &gix::Repository,
    (branch, from, onto): (&RawRefName, &CommitId, &CommitId),
    [work, next]: [gix::ObjectId; 2],
    merged: [(&str, gix::ObjectId); 2],
    (paths, said): (&[PlannedPath], &str),
) -> Result<CommitId, VcsError> {
    let when = git
        .find_commit(oid(onto))
        .or_failed("read a commit")?
        .time()
        .or_failed("read a commit")?
        .seconds;
    let snapshot =
        |tree, said| whole::commit_object(git, tree, std::slice::from_ref(from), said, Some(when));
    let work = snapshot(work, "rwv carry: files")?;
    let next = snapshot(next, "rwv carry: next-commit record")?;
    let mut tree = git
        .edit_tree(gix::ObjectId::empty_tree(git.object_hash()))
        .or_failed("write a plan")?;
    for (name, id) in merged {
        tree.upsert(name, gix::objs::tree::EntryKind::Tree, id)
            .or_failed("write a plan")?;
    }
    let said = git.write_blob(said).or_failed("write a plan")?;
    tree.upsert(SAID_FILE, gix::objs::tree::EntryKind::Blob, said)
        .or_failed("write a plan")?;
    let tree = tree.write().or_failed("write a plan")?.detach();
    let mut message = format!("{PLAN_SUBJECT}\n\nfrom {from}\nbranch {branch}\nonto {onto}\n");
    for path in paths {
        message.push_str(&path_line(path));
        message.push('\n');
    }
    whole::commit_object(git, tree, &[work, next, onto.clone()], &message, Some(when))
}

pub(super) struct ReadPlan {
    branch: RawRefName,
    from: CommitId,
    onto: CommitId,
    pub(super) paths: Vec<PlannedPath>,
    /// The files the plan carried.
    pub(super) work: BTreeMap<String, Blob>,
    said: String,
}

pub(super) fn read_plan(git: &gix::Repository, plan: &CommitId) -> Result<ReadPlan, VcsError> {
    let what = "read a carry's plan";
    let commit = git.find_commit(oid(plan)).or_failed(what)?;
    let message = commit.message_raw().or_failed(what)?.to_string();
    let mut lines = message.lines();
    if lines.next() != Some(PLAN_SUBJECT) || lines.next() != Some("") {
        return Err(failed(what, format!("{plan} is none")));
    }
    let mut field = |name: &str| {
        lines
            .next()
            .and_then(|line| line.strip_prefix(name)?.strip_prefix(' '))
            .map(str::to_owned)
            .ok_or_else(|| failed(what, format!("{plan} has no `{name}` line")))
    };
    let (from, branch, onto) = (field("from")?, field("branch")?, field("onto")?);
    let paths = lines
        .map(|line| parse_path_line(line).ok_or_else(|| failed(what, line)))
        .collect::<Result<Vec<_>, _>>()?;
    let tree = commit.tree().or_failed(what)?;
    let held = |name: &str| -> Result<Option<gix::ObjectId>, VcsError> {
        let found = tree.lookup_entry_by_path(name).or_failed(what)?;
        Ok(found.map(|entry| entry.object_id()))
    };
    let work = held("work")?.ok_or_else(|| failed(what, format!("{plan} carries no files")))?;
    let said = match held(SAID_FILE)? {
        Some(id) => String::from_utf8_lossy(&index::text(git, id)?).into_owned(),
        None => String::new(),
    };
    let id = |text: &str| CommitId::parse(text).map_err(|_| failed(what, text));
    Ok(ReadPlan {
        branch: RawRefName::new(branch),
        from: id(&from)?,
        onto: id(&onto)?,
        paths,
        work: whole::blobs(index::entries_of_tree(git, work)?),
        said,
    })
}

/// What each carry did, from its plan and what stands conflicted now.
pub(in crate::jj) fn report(dir: &Path, carries: &[CarryDone]) -> Result<Vec<Carried>, VcsError> {
    let git = gix_at(dir)?;
    let unmerged = index::unmerged(&*index::open(&git)?);
    carries
        .iter()
        .map(|done| {
            let id = CommitId::parse(&done.plan)
                .map_err(|_| failed("read a carry's plan", done.plan.as_str()))?;
            let plan = read_plan(&git, &id)?;
            let mut conflicts = Vec::new();
            let mut kept_in_backup = Vec::new();
            for p in &plan.paths {
                kept_in_backup.extend(p.kept_only_in_backup.iter().map(|version| KeptVersion {
                    path: p.path.clone(),
                    version: match version {
                        carry_plan::Version::Working => Version::Working,
                        carry_plan::Version::NextCommit => Version::NextCommit,
                    },
                    derived: p.derived,
                }));
                let Some(sides) = unmerged.get(&p.path) else {
                    continue;
                };
                let standing: Vec<Staged> = (1u8..)
                    .zip(sides)
                    .filter_map(|(stage, side)| {
                        let entry = planned_entry(whole::blob((*side)?));
                        Some(Staged { stage, entry })
                    })
                    .collect();
                let kind = match &p.conflict {
                    Some(kind) if standing == p.index_target.entries() => {
                        seam_conflict_kind(kind.clone())
                    }
                    _ => ConflictKind::ChangedAfterStop,
                };
                conflicts.push(Conflict {
                    path: p.path.clone(),
                    kind,
                    base: None,
                    yours: None,
                    incoming: None,
                });
            }
            Ok(Carried {
                branch: plan.branch,
                from: plan.from,
                stands_on: plan.onto,
                conflicts,
                kept_in_backup,
                backup: BackupName::new(done.backup.name.as_str()),
                finish_backup: done
                    .finish_backup
                    .as_ref()
                    .map(|kept| BackupName::new(kept.name.as_str())),
                vcs_said: plan.said,
            })
        })
        .collect()
}

/// Log the files written on `onto`, and say how the branch stands to them;
/// where it is gone, taken or moved on under a conflict, HEAD is detached on
/// what the files hold.
pub(super) fn stand_on(
    at: &At<'_>,
    branch: &RawRefName,
    (from, onto): (&CommitId, &CommitId),
) -> Result<Onward, VcsError> {
    brought_to(at, from, onto, &attached(branch))?;
    crate::test_pause::point("carry-attaching");
    let repo = gix_at(at.dir)?;
    let hold = match head::tip(&repo, &format!("{}{branch}", head::HEADS))? {
        None => StoredHold::BranchGone,
        Some(tip) => match in_use_elsewhere(at, branch) {
            Some(dir) => StoredHold::BranchElsewhere(dir),
            None if tip == *onto => return Ok(Onward::Done),
            None if index::unmerged(&*index::open(&repo)?).is_empty() => {
                return Ok(Onward::MovedOn)
            }
            None => StoredHold::ConflictsBeforeMovingOn { to: tip },
        },
    };
    let there = On::Detached { at: onto.clone() };
    let said = "rwv: the carried files stand on";
    let on = head::on(&repo)?;
    recording::head_moves(at.dir, &on, &there)?;
    head::attach(&repo, &on, &there, Some(said))?;
    Ok(Onward::Held(hold))
}

fn attached(branch: &RawRefName) -> String {
    format!("rwv: carried the edits onto {branch}")
}

/// Put HEAD back on `branch` with the files standing at `files_at`.
fn attach_at(at: &At<'_>, branch: &RawRefName, files_at: &CommitId) -> Result<(), VcsError> {
    let repo = gix_at(at.dir)?;
    let to = On::Branch {
        name: branch.clone(),
        tip: Some(files_at.clone()),
    };
    let on = head::on(&repo)?;
    recording::head_moves(at.dir, &on, &to)?;
    head::attach(&repo, &on, &to, Some("rwv: back on its branch"))
}

pub(super) fn record(
    at: &At<'_>,
    branch: &RawRefName,
    stands_on: &CommitId,
    carries: &[CarryDone],
    stop: Option<StoredHold>,
) -> Result<(), VcsError> {
    let id = match checkout_record::read(at.private_dir)? {
        Some(held) if matches!(held.body, RecordBody::Carry { .. }) => held.id,
        _ => checkout_record::fresh_id(),
    };
    checkout_record::write(
        at.private_dir,
        &CheckoutRecord {
            id,
            stop,
            body: RecordBody::Carry {
                branch: branch.as_str().to_owned(),
                at: stands_on.as_str().to_owned(),
                carries: carries.to_vec(),
            },
        },
    )
}

impl JjCheckout {
    fn carry_start(&self, seen: &CheckoutView) -> Result<Start, VcsError> {
        match (&seen.on, &seen.standing) {
            (On::Branch { name, .. }, Standing::Behind { files_at }) => Ok(Start {
                branch: name.clone(),
                from: files_at.clone(),
                set_back: false,
            }),
            (On::Detached { at }, _) => match set_back_of(seen) {
                Some(branch) => Ok(Start {
                    branch,
                    from: at.clone(),
                    set_back: true,
                }),
                None => Err(self.refused(Why::Unsupported, seen)),
            },
            _ => Err(self.refused(Why::Unsupported, seen)),
        }
    }

    /// `BranchTip` for a checkout whose edits are carried or set aside, or
    /// one a whole restore set back.
    pub(super) fn plan_onto_tip(
        &self,
        seen: &CheckoutView,
        policy: EditsPolicy,
    ) -> Result<BringPlan, VcsError> {
        let to = BringTo::BranchTip { edits: policy };
        let set_back = set_back_of(seen);
        let mut startable = seen.clone();
        if set_back.is_some() {
            startable.stopped = None;
        }
        self.at()?.startable(&startable)?;
        if policy == EditsPolicy::Carry {
            if let (On::Branch { tip: Some(tip), .. }, Standing::Current { .. }) =
                (&seen.on, &seen.standing)
            {
                return self.plan_branch_tip(seen, to, tip);
            }
            let start = self.carry_start(seen)?;
            let planned = plan_with_nothing_staged_as_at_the_tip(
                &self.at()?,
                seen,
                &start.branch,
                &start.from,
            )?;
            return Ok(BringPlan {
                seen: seen.clone(),
                to,
                from: Some(start.from),
                target: Some(planned.onto),
                set_back,
                writes: planned.paths.into_iter().map(|p| p.path).collect(),
                held: planned.held,
            });
        }
        let Some(branch) = set_back else {
            return self.plan_set_aside(seen, to);
        };
        let On::Detached { at: files_at } = &seen.on else {
            return Err(self.refused(Why::Moved, seen));
        };
        let tip = head::tip(&gix_at(&self.dir)?, &format!("{}{branch}", head::HEADS))?
            .ok_or_else(|| self.refused(Why::Unsupported, seen))?;
        let mut plan = match policy {
            EditsPolicy::SetAside => every_edit_out(seen, to, files_at, &tip),
            _ => self.planned(seen, to, Some(files_at), &tip)?,
        };
        plan.set_back = Some(branch);
        Ok(plan)
    }

    fn plan_set_aside(&self, seen: &CheckoutView, to: BringTo) -> Result<BringPlan, VcsError> {
        let On::Branch { tip: Some(tip), .. } = &seen.on else {
            return Err(self.refused(Why::Unsupported, seen));
        };
        let files_at = match &seen.standing {
            Standing::Current { .. } => return self.plan_branch_tip(seen, to, tip),
            Standing::Unknown(_) => return Ok(every_edit_out(seen, to, tip, tip)),
            Standing::Behind { files_at } => files_at,
        };
        if !self.store.history().is_ancestor(files_at, tip)? {
            return Ok(every_edit_out(seen, to, files_at, tip));
        }
        let plan = self.plan_branch_tip(seen, to, tip)?;
        let (held, out): (Vec<Held>, Vec<Held>) = plan
            .held
            .iter()
            .cloned()
            .partition(|h| matches!(h.why, HeldWhy::NotCompared | HeldWhy::InTheWay));
        Ok(BringPlan {
            writes: out.into_iter().map(|h| h.path).collect(),
            held,
            ..plan
        })
    }

    pub(super) fn bring_carry(&self, plan: BringPlan) -> Result<Brought, VcsError> {
        let now = self.as_planned(&plan)?;
        let start = self.carry_start(&now)?;
        let at = self.at()?;
        let mut carries = Vec::new();
        if start.set_back {
            if let Some(held) = checkout_record::read(at.private_dir)? {
                if let RecordBody::Carry { carries: done, .. } = held.body {
                    carries = done;
                }
            }
            attach_at(&at, &start.branch, &start.from)?;
            release_record(&at)?;
        }
        self.carry_on(&now, start.branch, start.from, carries)
    }

    fn as_planned(&self, plan: &BringPlan) -> Result<CheckoutView, VcsError> {
        if !plan.held.is_empty() {
            return Err(self.refused(Why::EditsHeld(plan.held.clone()), &plan.seen));
        }
        let now = super::read(&self.dir)?;
        let set_back = plan.set_back.is_some();
        let stopped = now.stopped.is_some() != set_back || set_back_of(&now) != plan.set_back;
        if now.on != plan.seen.on || now.standing != plan.seen.standing || stopped {
            return Err(self.refused(Why::Moved, &now));
        }
        Ok(now)
    }

    /// Carry onto the branch's tip until it stops moving, then record and
    /// report every carry made.
    fn carry_on(
        &self,
        before: &CheckoutView,
        branch: RawRefName,
        mut from: CommitId,
        mut carries: Vec<CarryDone>,
    ) -> Result<Brought, VcsError> {
        let at = self.at()?;
        let mut effects = Vec::new();
        let stop = loop {
            let now = super::read(&self.dir)?;
            let planned = plan_with_nothing_staged_as_at_the_tip(&at, &now, &branch, &from)
                .and_then(|planned| match planned.held.is_empty() {
                    true => Ok(planned),
                    false => Err(self.refused(Why::EditsHeld(planned.held), &now)),
                })
                .map_err(|refused| self.after(refused, before, &effects))?;
            let write = {
                let repo = gix_at(&self.dir)?;
                let source = BackupSource::Branch(branch.clone());
                let (kept, effect) = whole::keep(
                    (self.store.id(), &repo),
                    &source,
                    Some(RestorePointMark::Carry),
                    Some(&from),
                    &planned.now,
                    Beside::Plan(&planned.plan),
                )?;
                effects.push(effect);
                carries.push(CarryDone {
                    backup: whole::named(&kept),
                    plan: planned.plan.as_str().to_owned(),
                    finish_backup: None,
                });
                WholeWrite {
                    kept: kept.backup().tip.id().clone(),
                    target: whole::commit(
                        &repo,
                        Some(&planned.onto),
                        &planned.target,
                        Beside::Nothing,
                    )?,
                    kind: Kind::Carry,
                    point: kept.backup().name.clone(),
                    to: Stand {
                        branch: Some(branch.clone()),
                        at: Some(planned.onto.clone()),
                        files: None,
                        unfilled: false,
                    },
                }
            };
            crate::test_pause::point("carry-backup");
            let written = write.run(&at, |_| {
                let onward = stand_on(&at, &branch, (&from, &planned.onto))?;
                record(&at, &branch, &planned.onto, &carries, onward.hold())?;
                Ok((onward, Vec::new()))
            })?;
            let Some((_, onward)) = written else {
                let now = super::read(&self.dir)?;
                return Err(self.after(self.refused(Why::Saved, &now), before, &effects));
            };
            from = planned.onto;
            match onward {
                Onward::Done => break None,
                Onward::Held(hold) => break Some(hold),
                Onward::MovedOn => {}
            }
        };
        self.carried(before, carries, stop, effects)
    }

    fn carried(
        &self,
        before: &CheckoutView,
        carries: Vec<CarryDone>,
        stop: Option<StoredHold>,
        mut effects: Vec<Effect>,
    ) -> Result<Brought, VcsError> {
        drop(Session::open(&self.dir)?);
        let carries = report(&self.dir, &carries)?;
        let view = super::read(&self.dir)?;
        effects.insert(0, self.effect(&before.on, &view.on));
        if let Some(held) = checkout_record::read(&self.private_dir)? {
            effects.push(Effect::Record {
                key: self.record_key(held.id),
                kept: true,
            });
        }
        let conflicts = carries.iter().flat_map(|carried| &carried.conflicts);
        Ok(Brought {
            view,
            effect: Effect::Many(effects),
            wrote: conflicts.map(|conflict| conflict.path.clone()).collect(),
            edits: EditsOutcome::Carried {
                carries,
                held: stop.map(|hold| hold.hold()),
            },
        })
    }

    fn record_key(&self, id: crate::vcs::RecordId) -> RecordKey {
        RecordKey::Checkout {
            dir: self.dir.clone(),
            id,
        }
    }

    /// `refused` naming what the call did before it.
    fn after(&self, refused: VcsError, before: &CheckoutView, effects: &[Effect]) -> VcsError {
        match refused {
            VcsError::Refused { repo, mut refusal } => {
                let mut done = effects.to_vec();
                if let Some(crate::vcs::Now::Checkout(now)) = &refusal.now {
                    done.insert(0, self.effect(&before.on, &now.on));
                }
                refusal.effect = Some(Effect::Many(done));
                VcsError::Refused { repo, refusal }
            }
            other => other,
        }
    }

    pub(super) fn resume_carry(&self, seen: &CheckoutView) -> Result<Resumed, VcsError> {
        let at = self.at()?;
        if let Some(busy) = &seen.busy {
            return Err(self.refused(Why::Busy(busy.by.clone()), seen));
        }
        let now = super::read(&self.dir)?;
        if now.on != seen.on {
            return Err(self.refused(Why::Moved, &now));
        }
        let held = checkout_record::read(at.private_dir)?;
        let (branch, carries) = match held.map(|held| (held.stop, held.body)) {
            Some((
                Some(
                    StoredHold::ConflictsBeforeMovingOn { .. }
                    | StoredHold::BranchGone
                    | StoredHold::BranchElsewhere(_),
                ),
                RecordBody::Carry {
                    branch, carries, ..
                },
            )) => (RawRefName::new(branch), carries),
            _ => return Err(self.refused(Why::Unsupported, &now)),
        };
        if !now.unresolved_paths().is_empty() {
            return Err(self.refused(Why::Stopped, &now));
        }
        let On::Detached { at: files_at } = &now.on else {
            return Err(self.refused(Why::Moved, &now));
        };
        let tip = head::tip(&gix_at(&self.dir)?, &format!("{}{branch}", head::HEADS))?;
        let still = match (&tip, in_use_elsewhere(&at, &branch)) {
            (None, _) => Some(StoredHold::BranchGone),
            (_, Some(dir)) => Some(StoredHold::BranchElsewhere(dir)),
            (Some(_), None) => None,
        };
        record(&at, &branch, files_at, &carries, still.clone())?;
        if still.is_some() {
            return self
                .carried(&now, carries, still, Vec::new())
                .map(Resumed::Carry);
        }
        attach_at(&at, &branch, files_at)?;
        match tip.as_ref() == Some(files_at) {
            true => self.carried(&now, carries, None, Vec::new()),
            false => self.carry_on(&now, branch, files_at.clone(), carries),
        }
        .map(Resumed::Carry)
    }

    /// Keep the whole state, take `plan`'s paths out of it, and bring the
    /// rest to the branch's tip.
    pub(super) fn set_aside(
        &self,
        plan: BringPlan,
        key: Option<&RecordKey>,
    ) -> Result<Brought, VcsError> {
        let now = self.as_planned(&plan)?;
        let at = self.at()?;
        let planned = "a planned set-aside has both ends";
        let (from, onto) = (plan.from.expect(planned), plan.target.expect(planned));
        let branch = plan
            .set_back
            .as_ref()
            .or(now.on.branch())
            .expect("a set-aside ends on a branch")
            .clone();
        let source = BackupSource::Branch(branch.clone());
        let forward = self.store.history().is_ancestor(&from, &onto)?;
        let mut effects = Vec::new();
        let (write, wrote) = {
            let repo = gix_at(&self.dir)?;
            if !forward && records::unreached(&repo, &from)? {
                let common_dir = at.common_dir;
                effects.push(records::keep(self.store.id(), common_dir, &source, &from, None)?.1);
            }
            let before = whole::now(&repo)?;
            let tip = whole::blobs(index::entries_of(&repo, &onto)?);
            let left = match forward {
                true => whole::blobs(index::entries_of(&repo, &from)?),
                false => tip.clone(),
            };
            let mut target = before.clone();
            let moved = crate::git::shared::restore_backup::differing(&left, &tip);
            let names = Names::new(&self.dir, before.recs.keys());
            let mut in_the_way: Vec<Held> = moved
                .iter()
                .filter(|path| {
                    tip.contains_key(*path)
                        && !before.recs.contains_key(*path)
                        && !names.strangers(path).is_empty()
                })
                .map(|path| Held {
                    path: path.clone(),
                    why: HeldWhy::InTheWay,
                })
                .collect();
            for path in moved.iter().chain(&plan.writes) {
                let to = tip.get(path);
                put(&mut target.files, path, to);
                put(&mut target.recs, path, to.cloned().map(Rec::Entry).as_ref());
            }
            whole::refuse_unhonored(&repo, &before, &target)?;
            for way in whole::in_the_way(&self.dir, &before, &target) {
                if !in_the_way.iter().any(|h| h.path == way.path) {
                    in_the_way.push(way);
                }
            }
            if !in_the_way.is_empty() {
                return Err(self.refused(Why::EditsHeld(in_the_way), &now));
            }
            let (kept, effect) = whole::keep(
                (self.store.id(), &repo),
                &source,
                Some(RestorePointMark::SetAside),
                Some(&from),
                &before,
                Beside::Nothing,
            )?;
            effects.push(effect);
            let write = WholeWrite {
                kept: kept.backup().tip.id().clone(),
                target: whole::commit(&repo, Some(&onto), &target, Beside::Nothing)?,
                kind: Kind::SetAside,
                point: kept.backup().name.clone(),
                to: Stand {
                    branch: Some(branch.clone()),
                    at: Some(onto.clone()),
                    files: None,
                    unfilled: false,
                },
            };
            (write, kept.backup().clone())
        };
        crate::test_pause::point("setaside-backup");
        let written = write.run(&at, |_| {
            if plan.set_back.is_some() {
                attach_at(&at, &branch, &from)?;
                release_record(&at)?;
            }
            brought_to(&at, &from, &onto, "rwv: set aside and brought up")?;
            self.record_set_aside(&at, &onto, &wrote, &plan.writes, key)?;
            Ok(((), Vec::new()))
        })?;
        if written.is_none() {
            let stands = super::read(&self.dir)?;
            return Err(self.after(self.refused(Why::Moved, &stands), &now, &effects));
        }
        drop(Session::open(&self.dir)?);
        let view = super::read(&self.dir)?;
        effects.insert(0, self.effect(&now.on, &view.on));
        Ok(Brought {
            view,
            effect: Effect::Many(effects),
            wrote: plan.writes,
            edits: EditsOutcome::SetAside { backup: wrote.name },
        })
    }

    fn record_set_aside(
        &self,
        at: &At<'_>,
        onto: &CommitId,
        backup: &crate::vcs::Backup,
        wrote: &[String],
        key: Option<&RecordKey>,
    ) -> Result<(), VcsError> {
        match key {
            Some(key) => records::write_stored(
                at.common_dir,
                key,
                &records::Stored::Brought {
                    stands_on: onto.clone(),
                    wrote: wrote.to_vec(),
                    set_aside: Some(backup.name.as_str().to_owned()),
                },
            ),
            None => checkout_record::write(
                at.private_dir,
                &CheckoutRecord {
                    id: checkout_record::fresh_id(),
                    stop: None,
                    body: RecordBody::SetAside {
                        backup: BackupRef::of(backup),
                        stands_on: onto.clone(),
                    },
                },
            ),
        }
    }
}

/// A set-aside of every tracked difference, holding only what git does not
/// compare.
fn every_edit_out(
    seen: &CheckoutView,
    to: BringTo,
    from: &CommitId,
    target: &CommitId,
) -> BringPlan {
    let uncompared = |kind: &EditKind| matches!(kind, EditKind::NotCompared(_));
    let tracked = || seen.edits.iter().filter(|e| e.kind != EditKind::Untracked);
    BringPlan {
        seen: seen.clone(),
        to,
        from: Some(from.clone()),
        target: Some(target.clone()),
        set_back: None,
        writes: tracked().map(|e| e.path.clone()).collect(),
        held: tracked()
            .filter(|e| uncompared(&e.kind))
            .map(|e| Held {
                path: e.path.clone(),
                why: HeldWhy::NotCompared,
            })
            .collect(),
    }
}
