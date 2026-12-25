//! One checkout: read through git's own files, moved through jj.

use super::change::Edits;
use super::engine::{self, Session, Settle};
use super::integrate::{self, At, Fresh};
use super::present::filters::Converter;
use super::present::head::RefMove;
use super::present::names::{self, Names};
use super::present::unsettled::{but_jjs_own, AtOpen};
use super::present::{
    blobs, config, head, hooks, index, sparse, status, stops, unsettled, unsupported,
};
use super::write::{Recording, Said};
use super::{gix_at, hold, moved_elsewhere, other_versions, records, set_aside, OrFailed};
use crate::git::shared::{checkout_record, recorded_stop, restore_backup::State, Layout};
use crate::path_spelling::{printed_path, CanonicalPath};
use crate::vcs::{
    Annotation, BackupName, BackupRead, BackupReading, BackupRestore, BackupWitness, BringPlan,
    BringTo, Brought, Busy, BusyBy, Checkout, CheckoutOps, CheckoutView, CommitId, CommitWhat,
    Committed, Conflict, DiscardOutcome, Edit, EditKind, EditsOutcome, EditsPolicy, Effect, Held,
    HeldWhy, Hold, Holder, Holds, Integrated, Integration, Interrupted, MoveWarrant, On, Outcome,
    PathStanding, Placed, Placer, RawRefName, RecordKey, RecoverHow, Recovered, RestoredBackup,
    Resumed, Spelled, Staging, Standing, Stopped, StoppedKind, Store, TrackedFile, UncomparedPaths,
    Unknown, VcsError, Why,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(super) mod backups;
pub(super) mod carry;
mod placing;
pub(super) mod unfinished;
pub(super) mod whole;
pub(super) use placing::Fill;
pub(super) use whole::{leave, left_standing};

#[derive(Debug)]
struct JjCheckout {
    dir: PathBuf,
    private_dir: PathBuf,
    pointer: Option<String>,
    store: Store,
    is_home: bool,
    store_waits: Option<String>,
}

fn pointer(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(".git")).ok()
}

pub(super) fn open(dir: &Path) -> Result<Checkout, VcsError> {
    if dir.join(".git").symlink_metadata().is_err() {
        return Err(super::not_opened(dir));
    }
    let repo = gix_at(dir)?;
    if repo.workdir().is_none() {
        return Err(match config::marked_bare(&repo) {
            Some(_) => VcsError::marked_bare(dir),
            None => super::not_opened(dir),
        });
    }
    unsupported::at_open(&repo, dir)?;
    let private_dir = repo.git_dir().to_path_buf();
    let mut store_waits = None;
    if crate::engine::only_reads() {
        store_waits = match engine::read_store(&repo)? {
            None => set_aside::store_to_make(dir)?,
            named => named,
        };
    } else {
        if let Some(home) = engine::home_unless_bare(&repo)? {
            other_versions::refuse_a_newer(&home)?;
        }
        super::pending::recover(&repo)?;
        sparse::mark_left_out(&repo)?;
    }
    let is_home = private_dir == repo.common_dir();
    Ok(std::sync::Arc::new(JjCheckout {
        dir: dir.to_path_buf(),
        private_dir,
        pointer: pointer(dir),
        store: super::store::of(&repo)?,
        is_home,
        store_waits,
    }))
}

/// The files and the index of the checkout `seen` shows, with the `ignored`
/// files given, and the commit they stand on.
fn whole_now<'a>(
    repo: &gix::Repository,
    seen: &'a CheckoutView,
    ignored: &[String],
) -> Result<(State, Option<&'a CommitId>), VcsError> {
    let mut state = whole::now(repo)?;
    add_files(repo, &mut state, ignored)?;
    let files_at = match &seen.standing {
        Standing::Behind { files_at } => Some(files_at),
        Standing::Current { .. } | Standing::Unknown(_) => seen.on.commit(),
    };
    Ok((state, files_at))
}

fn add_files<'p>(
    repo: &gix::Repository,
    state: &mut State,
    paths: impl IntoIterator<Item = &'p String>,
) -> Result<(), VcsError> {
    let held = index::open(repo)?;
    let mut files = index::Files::of(repo, &held)?;
    for path in paths {
        if let Some(entry) = files.stored(path)? {
            state.files.insert(path.clone(), whole::blob(entry));
        }
    }
    Ok(())
}

/// Whether the checkout at `dir` holds all that `kept` says one held.
pub(super) fn holds(dir: &Path, kept: &CommitId) -> Result<bool, VcsError> {
    let repo = gix_at(dir)?;
    let kept = whole::read(&repo, kept)?.state;
    let mut now = whole::now(&repo)?;
    let ignored: Vec<_> = kept
        .files
        .keys()
        .filter(|p| !now.files.contains_key(*p))
        .collect();
    add_files(&repo, &mut now, ignored)?;
    Ok(now == kept)
}

/// Keep what [`whole_now`] reads as a restore point.
pub(super) fn keep_whole(
    id: &crate::vcs::StoreId,
    dir: &Path,
    seen: &CheckoutView,
    mark: Option<crate::vcs::RestorePointMark>,
    ignored: &[String],
) -> Result<(BackupWitness, Effect), VcsError> {
    let repo = gix_at(dir)?;
    let (state, files_at) = whole_now(&repo, seen, ignored)?;
    whole::keep(
        (id, &repo),
        &seen.backup_source(),
        mark,
        files_at,
        &state,
        whole::Beside::Nothing,
    )
}

/// The commit [`keep_whole`] keeps, which no ref names yet.
pub(super) fn whole_commit(dir: &Path, seen: &CheckoutView) -> Result<CommitId, VcsError> {
    let repo = gix_at(dir)?;
    let (state, files_at) = whole_now(&repo, seen, &[])?;
    whole::commit(&repo, files_at, &state, whole::Beside::Nothing)
}

/// Bring the checkout at `dir`, which holds no edit, to all that `kept` says
/// one held.
pub(super) fn put_whole_back(dir: &Path, kept: &CommitId) -> Result<(), VcsError> {
    if holds(dir, kept)? {
        return Ok(());
    }
    let now = whole_commit(dir, &read(dir)?)?;
    write_whole(dir, (now, kept.clone()), unfinished::Kind::PutBack, kept)
}

/// Write the files and index entries that the checkout at `dir`, whose making on
/// `at` was cut short, has none of: those of `held`, which keeps a whole state,
/// or of `at` itself. What stands there stays as it is.
pub(super) fn fill_around(
    dir: &Path,
    at: &CommitId,
    held: Option<&CommitId>,
) -> Result<(), VcsError> {
    let repo = gix_at(dir)?;
    let mut to = whole::read(&repo, held.unwrap_or(at))?.state;
    let paths: Vec<String> = to.files.keys().cloned().collect();
    let seen = read(dir)?;
    let (now, _) = whole_now(&repo, &seen, &paths)?;
    let link = format!("{:06o}", gix::index::entry::Mode::COMMIT.bits());
    to.files.retain(|path, (mode, _)| {
        let holds_files = *mode != link && !index::files_under(dir, path).is_empty();
        index::cut_off_by(dir, path).is_none() && !holds_files
    });
    let kept = whole::commit(&repo, Some(at), &now, whole::Beside::Nothing)?;
    to.files.extend(now.files);
    to.recs.extend(now.recs);
    let target = whole::commit(&repo, Some(at), &to, whole::Beside::Nothing)?;
    write_whole(dir, (kept, target), unfinished::Kind::Fill, at)
}

fn write_whole(
    dir: &Path,
    (kept, target): (CommitId, CommitId),
    kind: unfinished::Kind,
    of: &CommitId,
) -> Result<(), VcsError> {
    let repo = gix_at(dir)?;
    let write = unfinished::WholeWrite {
        kept,
        target,
        kind,
        point: crate::vcs::BackupName::new(of.short()),
        to: super::change::Stand::of(&head::on(&repo)?),
    };
    let at = At {
        dir,
        private_dir: repo.git_dir(),
        common_dir: repo.common_dir(),
    };
    match write.run(&at, |_| Ok(((), Vec::new())))? {
        Some((wrote, ())) if wrote.left.is_empty() => Ok(()),
        _ => Err(VcsError::refused(dir, Why::Moved)),
    }
}

fn busy(common_dir: &Path, git_dir: &Path) -> Option<Busy> {
    let mark = printed_path(git_dir).join("index.lock");
    let meta = mark.symlink_metadata().ok()?;
    if hold::goes_with_the_store(common_dir, &mark) {
        return None;
    }
    Some(Busy {
        by: BusyBy::VcsMark,
        since: meta.modified().ok(),
        mark: Some(mark),
    })
}

fn recorded_elsewhere(repo: &gix::Repository, dir: &Path) -> Option<PathBuf> {
    if repo.git_dir() == repo.common_dir() {
        return None;
    }
    let recorded = std::fs::read_to_string(repo.git_dir().join("gitdir")).ok()?;
    let recorded = repo.git_dir().join(printed_path(recorded.trim()));
    let recorded = recorded.parent()?.to_path_buf();
    let same = CanonicalPath::of(&recorded).same_directory(dir);
    (!same).then_some(recorded)
}

/// What opening the checkout to write would first finish or follow there, and
/// where that leaves it; nothing where this verb opened it to write.
fn waits(
    repo: &gix::Repository,
    dir: &Path,
) -> Result<Option<(Option<Interrupted>, On)>, VcsError> {
    if !crate::engine::only_reads() {
        return Ok(None);
    }
    let (common_dir, git_dir) = (repo.common_dir(), repo.git_dir());
    let left = super::pending::left(common_dir)?;
    if let Some((cut_short, ends)) = left.and_then(|left| left.in_checkout(common_dir, git_dir)) {
        // A write put back was killed before it moved HEAD or a ref, so a move
        // it was to follow is still there to be followed after it.
        let followed = match cut_short.put_back {
            true => moved_elsewhere::moved_to(repo, dir)?,
            false => None,
        };
        let to = followed.or(ends).map_or_else(|| head::on(repo), Ok)?;
        return Ok(Some((Some(cut_short), to)));
    }
    Ok(moved_elsewhere::moved_to(repo, dir)?.map(|to| (None, to)))
}

pub(super) fn read(dir: &Path) -> Result<CheckoutView, VcsError> {
    let repo = gix_at(dir)?;
    let git_dir = repo.git_dir();
    let (interrupted, waits) = waits(&repo, dir)?.unzip();
    let interrupted = interrupted.flatten();
    let on = match &waits {
        Some(to @ On::Branch { .. }) if interrupted.is_none() => to.clone(),
        _ => head::on(&repo)?,
    };
    let stop = stops::read(git_dir)?;
    let by_jj = integrate::ended_by_jj(&repo)?;
    let kind = stop.as_ref().map(|s| s.kind);
    let kind = kind.or_else(|| by_jj.as_ref().map(|state| state.kind()));
    let replaying = kind == Some(StoppedKind::Replay);
    let mut edits = status::edits(&repo, on.commit(), replaying)?;
    let stopped = stop.map(|stop| -> Result<Stopped, VcsError> {
        let ours = integrate::read_state(git_dir)?.filter(|state| state.is(&stop));
        Ok(Stopped {
            kind: stop.kind,
            label: stop.label.to_owned(),
            moves_when_done: stop.moves,
            vcs_said: ours.as_ref().map(|s| s.said.clone()).unwrap_or_default(),
            record: ours.map(|state| state.key),
            hold: None,
            cut_short: false,
            at: stop.at,
        })
    });
    let stopped = stopped.transpose()?.or_else(|| {
        let state = by_jj?;
        Some(Stopped {
            kind: state.kind(),
            label: state.label().to_owned(),
            moves_when_done: state.branch().cloned(),
            at: state.stood.map(|stood| stood.at),
            vcs_said: state.said,
            record: Some(state.key),
            hold: None,
            cut_short: false,
        })
    });
    let stopped = match stopped {
        Some(stopped) => Some(stopped),
        None => recorded_stop(
            &Layout {
                dir,
                private_dir: git_dir,
                common_dir: repo.common_dir(),
            },
            &on,
        )?,
    };
    match stopped.is_some() {
        true => status::marker_lines(&repo, on.commit(), &mut edits)?,
        false => edits = but_jjs_own(&repo, on.commit(), edits)?,
    }
    let stop_stood = integrate::branch_at_stop(git_dir)?;
    let standing = standing(&repo, &on, &edits, stop_stood)?;
    let behind = match &standing {
        Standing::Behind { files_at } => {
            Some(path_standings(&repo, files_at, on.commit(), &edits).map_err(|e| format!("{e:#}")))
        }
        _ => None,
    };
    Ok(CheckoutView {
        standing,
        edits,
        stopped,
        interrupted,
        waits,
        store_waits: None,
        busy: busy(repo.common_dir(), git_dir),
        behind,
        left: head::left(git_dir),
        recorded_elsewhere: recorded_elsewhere(&repo, dir),
        unanchored: backups::unanchored(&repo)?
            .into_iter()
            .map(|named| BackupName::new(named.name))
            .collect(),
        on,
    })
}

fn standing(
    repo: &gix::Repository,
    on: &On,
    edits: &[crate::vcs::Edit],
    stop_stood: Option<CommitId>,
) -> Result<Standing, VcsError> {
    let Some(at) = on.commit() else {
        return Ok(Standing::Current { recorded: true });
    };
    Ok(match head::last_brought_to(repo.git_dir()).or(stop_stood) {
        Some(files_at) if files_at == *at => Standing::Current { recorded: true },
        Some(files_at) => match index::open(repo)?.entries().is_empty() {
            true => Standing::Current { recorded: true },
            false => Standing::Behind { files_at },
        },
        None if edits.iter().all(|e| e.kind == EditKind::Untracked) => {
            Standing::Current { recorded: false }
        }
        None => Standing::Unknown(
            match repo.config_snapshot().boolean("core.logAllRefUpdates") {
                Some(false) => Unknown::RecordingOff,
                _ => Unknown::RecordLost,
            },
        ),
    })
}

/// Each path the move from `files_at` to `head` changed, or that differs from
/// `head`, against both.
fn path_standings(
    repo: &gix::Repository,
    files_at: &CommitId,
    head: Option<&CommitId>,
    edits: &[crate::vcs::Edit],
) -> Result<Vec<PathStanding>, VcsError> {
    let at_head = head.map(|head| blobs::tree_of(repo, head)).transpose()?;
    let state = index::open(repo)?;
    let staged = index::staged(&state);
    let moved: BTreeMap<String, (index::Version, index::Version)> =
        blobs::changes_between(repo, Some(files_at), head)?
            .into_iter()
            .map(|(path, left, at_head)| (path, (left, at_head)))
            .collect();
    let mut paths: std::collections::BTreeSet<String> = moved.keys().cloned().collect();
    paths.extend(
        edits
            .iter()
            .filter(|e| !matches!(e.kind, EditKind::Untracked | EditKind::NotCompared(_)))
            .map(|e| e.path.clone()),
    );
    let top = repo.workdir().expect("a checkout has files");
    let names = Names::new(top, staged.keys());
    let stands_on_an_added_one = moved.iter().any(|(path, (left, at_head))| {
        let added = left.is_none() && at_head.is_some() && !staged.contains_key(path);
        added && names::occupied(top, path)
    });
    let left_files = match stands_on_an_added_one {
        true => Some(index::entries_of(repo, files_at)?),
        false => None,
    };
    let known = left_files
        .as_ref()
        .map(|left| Names::new(top, left.keys().chain(staged.keys())));
    let mut files = index::Files::of(repo, &state)?;
    paths
        .into_iter()
        .map(|path| {
            let (left, at_head) = match moved.get(&path) {
                Some(moved) => *moved,
                None => {
                    let both = blobs::version_at(repo, at_head, &path)?;
                    (both, both)
                }
            };
            let holds = |entry: index::Version| {
                if entry == at_head {
                    Holds::Head
                } else if entry == left {
                    Holds::LeftTip
                } else {
                    Holds::Other
                }
            };
            let shadowed = names.is_shadowed(&path);
            let file = match shadowed {
                true => staged.get(&path).copied(),
                false => files.stored(&path)?,
            };
            let added = left.is_none() && at_head.is_some() && !staged.contains_key(&path);
            let in_the_way: Vec<String> = match &known {
                Some(known) if added && file != at_head => {
                    known.in_the_way(&path).into_iter().collect()
                }
                _ => Vec::new(),
            };
            Ok(PathStanding {
                moved: moved.contains_key(&path),
                index: holds(staged.get(&path).copied()),
                file: match in_the_way.is_empty() {
                    true => holds(file),
                    false => Holds::Other,
                },
                compared: shadowed
                    || staged.contains_key(&path)
                    || top.join(&path).symlink_metadata().is_err(),
                in_the_way,
                path,
            })
        })
        .collect()
}

impl JjCheckout {
    fn at(&self) -> Result<At<'_>, VcsError> {
        Ok(At {
            dir: &self.dir,
            private_dir: self.private_dir()?,
            common_dir: self.store.shared_dir(),
        })
    }

    fn refused(&self, why: Why, seen: &CheckoutView) -> VcsError {
        VcsError::Refused {
            repo: self.dir.clone(),
            refusal: Box::new(crate::vcs::Refusal {
                why,
                now: Some(crate::vcs::Now::Checkout(Box::new(seen.clone()))),
                effect: None,
            }),
        }
    }

    /// What a move from `from` to `to` cannot take along: what is somebody's
    /// at a file jj holds in conflict in one of them.
    fn meeting(&self, from: Option<&CommitId>, to: &CommitId) -> Result<Vec<Held>, VcsError> {
        let git = gix_at(&self.dir)?;
        let met = AtOpen::between(&git, from, Some(to))?.held();
        status::telling_ignored(&git, met)
    }

    /// Each edit or untracked file standing on a path that `changed` from
    /// `start`.
    fn blocking(
        &self,
        seen: &CheckoutView,
        start: Option<&CommitId>,
        changed: &[blobs::Changed],
    ) -> Result<Vec<Held>, VcsError> {
        let had: BTreeMap<&str, bool> = changed
            .iter()
            .map(|(path, was, _)| (path.as_str(), was.is_some()))
            .collect();
        let is_held = |e: &&Edit| match had.get(e.path.as_str()) {
            Some(had) => e.kind != EditKind::Untracked && (e.kind != EditKind::Removed || *had),
            None => false,
        };
        let mut held: Vec<Held> = seen
            .edits
            .iter()
            .filter(is_held)
            .map(|e| Held {
                path: e.path.clone(),
                why: match e.kind {
                    EditKind::Unresolved(_) => HeldWhy::Unresolved,
                    EditKind::NotCompared(_) => HeldWhy::NotCompared,
                    _ => HeldWhy::EditedAndMoved,
                },
            })
            .collect();
        let added = |p: &&str| !had[p] && names::occupied(&self.dir, p);
        let added: Vec<&str> = had.keys().copied().filter(added).collect();
        if !added.is_empty() {
            let start = engine::index_entries(&gix_at(&self.dir)?, start)?;
            let names = Names::new(&self.dir, start.keys());
            let in_the_way = added.into_iter().flat_map(|path| names.in_the_way(path));
            held.extend(in_the_way.map(|path| Held {
                path,
                why: HeldWhy::InTheWay,
            }));
        }
        held.sort_by(|a, b| a.path.cmp(&b.path));
        held.dedup_by(|a, b| a.path == b.path);
        status::telling_ignored(&gix_at(&self.dir)?, held)
    }

    fn planned(
        &self,
        seen: &CheckoutView,
        to: BringTo,
        from: Option<&CommitId>,
        target: &CommitId,
    ) -> Result<BringPlan, VcsError> {
        let repo = gix_at(&self.dir)?;
        let changed = blobs::changes_between(&repo, from, Some(target))?;
        let mut held = self.blocking(seen, from, &changed)?;
        held.extend(self.meeting(from, target)?);
        held.sort_by(|a, b| a.path.cmp(&b.path));
        held.dedup_by(|a, b| a.path == b.path);
        Ok(BringPlan {
            seen: seen.clone(),
            to,
            from: from.cloned(),
            target: Some(target.clone()),
            set_back: None,
            writes: changed.into_iter().map(|(path, ..)| path).collect(),
            held,
        })
    }

    fn plan_branch_tip(
        &self,
        seen: &CheckoutView,
        to: BringTo,
        tip: &CommitId,
    ) -> Result<BringPlan, VcsError> {
        let files_at = match &seen.standing {
            Standing::Current { .. } => {
                return Ok(BringPlan {
                    seen: seen.clone(),
                    to,
                    from: Some(tip.clone()),
                    target: Some(tip.clone()),
                    set_back: None,
                    writes: Vec::new(),
                    held: Vec::new(),
                })
            }
            Standing::Unknown(why) => return Err(self.refused(Why::StandingUnknown(*why), seen)),
            Standing::Behind { files_at } => files_at,
        };
        if !self.store.history().is_ancestor(files_at, tip)? {
            return Err(self.refused(
                Why::Rewritten {
                    files_at: files_at.clone(),
                    tip: tip.clone(),
                },
                seen,
            ));
        }
        let standings = seen.path_standings(true)?;
        let taken_in_part = standings.iter().any(|s| s.moved && s.index == Holds::Head);
        let mut writes = Vec::new();
        let mut held = Vec::new();
        for s in standings {
            if !s.moved || (s.index, s.file) == (Holds::Head, Holds::Head) {
                continue;
            }
            let why = match (s.index, s.file) {
                (Holds::LeftTip, Holds::Head) => None,
                (Holds::LeftTip, Holds::LeftTip) if taken_in_part => Some(HeldWhy::TakenInPart),
                (Holds::LeftTip, Holds::LeftTip) => None,
                _ if !s.in_the_way.is_empty() => {
                    held.extend(s.in_the_way.into_iter().map(|path| Held {
                        path,
                        why: HeldWhy::InTheWay,
                    }));
                    continue;
                }
                _ if !s.compared => Some(HeldWhy::InTheWay),
                _ => Some(HeldWhy::EditedAndMoved),
            };
            match why {
                None => writes.push(s.path),
                Some(why) => held.push(Held { path: s.path, why }),
            }
        }
        if seen
            .edits
            .iter()
            .any(|e| matches!(e.kind, EditKind::Unresolved(_)))
        {
            held.extend(writes.drain(..).map(|path| Held {
                path,
                why: HeldWhy::Unresolved,
            }));
        }
        for met in self.meeting(Some(files_at), tip)? {
            if !held.iter().any(|held| held.path == met.path) {
                writes.retain(|path| *path != met.path);
                held.push(met);
            }
        }
        Ok(BringPlan {
            seen: seen.clone(),
            to,
            from: Some(files_at.clone()),
            target: Some(tip.clone()),
            set_back: None,
            writes,
            held: status::telling_ignored(&gix_at(&self.dir)?, held)?,
        })
    }

    fn effect(&self, before: &On, after: &On) -> Effect {
        let mut effects = Vec::new();
        if let (On::Branch { name, tip: from }, On::Branch { name: now, tip: to }) = (before, after)
        {
            if name == now && from != to {
                effects.push(Effect::Branch {
                    name: name.clone(),
                    from: from.clone(),
                    to: to.clone(),
                });
            }
        }
        if before.branch() != after.branch() {
            effects.push(Effect::Holds {
                dir: self.dir.clone(),
                branch: after.branch().cloned(),
            });
        }
        Effect::Many(effects)
    }

    fn brought(
        &self,
        plan: &BringPlan,
        key: Option<&RecordKey>,
        settle: Settle,
        born: Option<Effect>,
    ) -> Result<Brought, VcsError> {
        let target = plan.target.clone().expect("a planned move has a target");
        if !plan.held.is_empty() {
            return Err(self.refused(Why::EditsHeld(plan.held.clone()), &plan.seen));
        }
        let now = self.view()?;
        if now.on != plan.seen.on || now.standing != plan.seen.standing {
            return Err(self.refused(Why::Moved, &now));
        }
        if now.stopped.is_some() && plan.set_back.is_none() {
            return Err(self.refused(Why::Moved, &now));
        }
        let moves_head_alone = plan.from == plan.target
            && matches!(plan.to, BringTo::Switch { .. } | BringTo::Detach { .. });
        let mut session = match moves_head_alone {
            true => None,
            false => Some(Session::open(&self.dir)?),
        };
        if session.as_ref().is_some_and(|s| !s.stood_on(&plan.seen.on)) {
            return Err(self.refused(Why::Moved, &self.view()?));
        }
        integrate::record_detached_finished_outside(&self.at()?)?;
        let repo = gix_at(&self.dir)?;
        let what = match &plan.to {
            BringTo::BranchTip { .. } => "rwv: bring the files to the branch",
            BringTo::Advance { .. } => "rwv: advance",
            BringTo::Switch { .. } => "rwv: switch",
            BringTo::Detach { .. } => "rwv: detach",
            BringTo::Rewritten { .. } => "rwv: rewritten",
            BringTo::TakeFilesAsEdits => "rwv: take the files as edits",
        };
        for m in &settle.moves {
            if let (Some(to), Some(branch)) = (&m.to, m.name.strip_prefix(head::HEADS)) {
                engine::refuse_conflicted(&repo, branch, m.from.as_ref(), to)?;
            }
        }
        let rewrites = matches!(plan.to, BringTo::Rewritten { .. });
        let outcome = Outcome::Brought {
            stands_on: target.clone(),
            wrote: plan.writes.clone(),
            edits: EditsOutcome::None,
        };
        let said = Said {
            key: key.filter(|_| !rewrites),
            outcome: Some(records::stored(&outcome)),
            then: plan.set_back.as_ref().map(|_| -> Recording<'_> {
                Box::new(|_| unfinished::release_record(&self.at()?))
            }),
            ..Said::of(what)
        };
        match &mut session {
            Some(session) => session.settle(settle, said)?,
            None => Session::settle_head(&self.dir, &plan.seen.on, settle, said)?,
        }
        drop(session);
        hooks::after_move(&repo, &self.dir, &plan.to, plan.seen.on.commit(), &target);
        let view = self.view()?;
        let mut effects = vec![self.effect(&plan.seen.on, &view.on)];
        effects.extend(born);
        Ok(Brought {
            view,
            effect: Effect::Many(effects),
            wrote: plan.writes.clone(),
            edits: EditsOutcome::None,
        })
    }

    fn commit_onto(
        &self,
        seen: &CheckoutView,
        what: &CommitWhat,
        message: String,
        key: Option<&RecordKey>,
    ) -> Result<Committed, VcsError> {
        let On::Branch { name, tip: parent } = &seen.on else {
            return Err(self.refused(Why::Moved, seen));
        };
        let at_tip = matches!(seen.standing, Standing::Current { .. });
        if !at_tip || gix_at(&self.dir).and_then(|r| head::on(&r))? != seen.on {
            return Err(self.refused(Why::Moved, &self.view()?));
        }
        let repo = gix_at(&self.dir)?;
        let state = index::open(&repo)?;
        let staged = index::staged(&state);
        let below = blobs::tree_or_empty(&repo, parent.as_ref())?;
        let changes: index::Changes = match what {
            CommitWhat::Paths(paths) => paths
                .iter()
                .map(|path| (path.clone(), staged.get(path).copied()))
                .collect(),
            CommitWhat::AllEdits => {
                let staged = index::staged_over(&repo, &state, &staged, below)?.into_iter();
                let mut changes: index::Changes =
                    staged.map(|(path, _, staged)| (path, staged)).collect();
                let mut files = index::Files::for_a_commit(&repo, &state)?;
                for path in seen.tracked_paths() {
                    let stored = files.stored(&path)?;
                    changes.insert(path, stored);
                }
                changes
            }
            CommitWhat::Composed => unreachable!("a composed result is concluded before this"),
        };
        let scratch = repo.git_dir().join("rwv-jj-commit-index");
        let mut tree = index::changed_files(&repo, below, changes)?;
        let of_commit = match hooks::see_a_commit(&repo) {
            true => {
                let mut of_commit = index::of_tree(&repo, tree)?;
                index::write_to(&mut of_commit, &scratch)?;
                Some(index::staged(&of_commit))
            }
            false => None,
        };
        let message = hooks::before_commit(&repo, &self.dir, &scratch, &message);
        let hooked = match &of_commit {
            Some(_) => Some(index::staged(&of_commit_after(&scratch)?)),
            None => None,
        };
        let message = match message {
            Ok(message) => message,
            Err(refused) => {
                let _ = std::fs::remove_file(&scratch);
                return Err(refused);
            }
        };
        if let (Some(was), Some(hooked)) = (of_commit, hooked) {
            let changed = index::differing(&was, &hooked).into_iter();
            let changes = changed.map(|path| {
                let now = hooked.get(&path).copied();
                (path, now)
            });
            tree = index::changed_files(&repo, tree, changes.collect())?;
        }
        let mut session = Session::open(&self.dir)?;
        if !session.stood_on(&seen.on) {
            let _ = std::fs::remove_file(&scratch);
            return Err(self.refused(Why::Moved, &self.view()?));
        }
        let id = integrate::write(
            &session,
            Fresh {
                tree: super::engine::tree_at(&session, tree),
                parents: parent.iter().cloned().collect(),
                message: format!("{}\n", message.trim_end()),
                like: None,
                author: None,
            },
        )?;
        let outcome = Outcome::Committed { id: id.clone() };
        let subject = message.lines().next().unwrap_or_default();
        let made = session.settle(
            Settle {
                moves: vec![RefMove::branch(name, parent.as_ref(), Some(&id))],
                message: Some(format!("commit: {subject}")),
                edits: Edits::Stay,
                ..Settle::at(On::Branch {
                    name: name.clone(),
                    tip: Some(id.clone()),
                })
            },
            Said {
                key,
                outcome: Some(records::stored(&outcome)),
                ..Said::of("rwv: commit")
            },
        );
        drop(session);
        if made.is_ok() {
            hooks::after_commit(&repo, &self.dir, &scratch);
        }
        let _ = std::fs::remove_file(&scratch);
        made?;
        crate::test_pause::point("commit-made");
        let view = self.view()?;
        let effect = self.effect(&seen.on, &view.on);
        Ok(Committed {
            id: Some(id),
            view,
            effect,
        })
    }
}

fn of_commit_after(scratch: &Path) -> Result<gix::index::File, VcsError> {
    gix::index::File::at(
        scratch,
        gix::hash::Kind::Sha1,
        true,
        gix::index::decode::Options::default(),
    )
    .or_failed("read the index the hooks left")
}

impl CheckoutOps for JjCheckout {
    fn dir(&self) -> &Path {
        &self.dir
    }

    fn store(&self) -> &Store {
        &self.store
    }

    fn is_store_home(&self) -> bool {
        self.is_home
    }

    fn private_dir(&self) -> Result<&Path, VcsError> {
        match pointer(&self.dir) == self.pointer {
            true => Ok(&self.private_dir),
            false => Err(VcsError::refused(self.dir.clone(), Why::Replaced)),
        }
    }

    fn resolve(&self, spelled: &Spelled) -> Result<Option<CommitId>, VcsError> {
        let repo = gix_at(&self.dir)?;
        let text = spelled.as_str();
        if text.is_empty() || text.starts_with('-') {
            return Ok(None);
        }
        if CommitId::parse(text).is_err() {
            let mut meanings = Vec::new();
            for spelling in [
                format!("refs/{text}"),
                format!("refs/tags/{text}"),
                format!("refs/heads/{text}"),
                format!("refs/remotes/{text}"),
                format!("refs/remotes/{text}/HEAD"),
            ] {
                let named = gix::refs::FullName::try_from(spelling.as_str()).is_ok();
                if let Some(commit) = named
                    .then(|| head::tip(&repo, &spelling))
                    .transpose()?
                    .flatten()
                {
                    meanings.push(crate::vcs::Meaning { spelling, commit });
                }
            }
            let first = meanings.first().map(|m| m.commit.clone());
            match first {
                Some(first) if meanings.iter().all(|m| m.commit == first) => {
                    return Ok(Some(first))
                }
                Some(_) => {
                    return Err(VcsError::refused(
                        &self.dir,
                        Why::Ambiguous {
                            spelled: spelled.clone(),
                            meanings,
                        },
                    ))
                }
                None => {}
            }
        }
        let Ok(found) = repo.rev_parse_single(text) else {
            return Ok(None);
        };
        Ok(found
            .object()
            .ok()
            .and_then(|o| o.peel_to_commit().ok())
            .map(|c| super::commit_id(c.id)))
    }

    fn view(&self) -> Result<CheckoutView, VcsError> {
        self.private_dir()?;
        Ok(CheckoutView {
            store_waits: self.store_waits.clone(),
            ..read(&self.dir)?
        })
    }

    fn at_rest(&self) -> Result<Option<On>, VcsError> {
        let git_dir = self.private_dir()?;
        let repo = gix_at(&self.dir)?;
        if self.store_waits.is_some()
            || stops::kind(git_dir).is_some()
            || busy(repo.common_dir(), git_dir).is_some()
            || checkout_record::read(git_dir)?.is_some()
        {
            return Ok(None);
        }
        if integrate::ended_by_jj(&repo)?.is_some() || waits(&repo, &self.dir)?.is_some() {
            return Ok(None);
        }
        head::on(&repo).map(Some)
    }

    fn files_stand_at_head(&self) -> Result<bool, VcsError> {
        Ok(match self.at_rest()? {
            Some(on) => match on.commit() {
                Some(at) => head::last_brought_to(&self.private_dir).as_ref() == Some(at),
                None => true,
            },
            None => false,
        })
    }

    fn plan_bring(&self, seen: &CheckoutView, to: BringTo) -> Result<BringPlan, VcsError> {
        if let BringTo::BranchTip { edits } = &to {
            let set_back = seen
                .stopped
                .as_ref()
                .is_some_and(|s| s.hold == Some(Hold::SetBack));
            if set_back || *edits != EditsPolicy::Refuse {
                return self.plan_onto_tip(seen, *edits);
            }
        }
        self.at()?.startable(seen)?;
        let on_branch = match &seen.on {
            On::Branch { tip: Some(tip), .. } => Ok(tip),
            _ => Err(self.refused(Why::Unsupported, seen)),
        };
        let current = matches!(seen.standing, Standing::Current { .. });
        let repo = gix_at(&self.dir)?;
        let files_at = match index::never_written(&repo) {
            true => None,
            false => seen.on.commit(),
        };
        match &to {
            BringTo::BranchTip { .. } => self.plan_branch_tip(seen, to, on_branch?),
            BringTo::TakeFilesAsEdits => {
                let tip = on_branch?;
                match seen.standing {
                    Standing::Current { recorded: false } | Standing::Unknown(_) => Ok(BringPlan {
                        seen: seen.clone(),
                        to,
                        from: Some(tip.clone()),
                        target: Some(tip.clone()),
                        set_back: None,
                        writes: Vec::new(),
                        held: Vec::new(),
                    }),
                    _ => Err(self.refused(Why::Moved, seen)),
                }
            }
            BringTo::Advance {
                to: target,
                warrant,
            } => {
                let tip = on_branch?;
                if !current {
                    return Err(self.refused(Why::Moved, seen));
                }
                match warrant {
                    MoveWarrant::FastForward => {
                        if !self.store.history().is_ancestor(tip, target)? {
                            return Err(self.refused(Why::NotFastForward, seen));
                        }
                    }
                    MoveWarrant::Kept(kept) => {
                        if kept.backup().tip.id() != tip || kept.store() != self.store.id() {
                            return Err(self.refused(Why::Moved, seen));
                        }
                    }
                    MoveWarrant::Birth => return Err(self.refused(Why::Unsupported, seen)),
                }
                let target = target.clone();
                self.planned(seen, to, Some(tip), &target)
            }
            BringTo::Rewritten { to: target, key } => {
                let tip = on_branch?;
                let named = matches!(
                    records::record(self.store.shared_dir(), key)?.and_then(|r| r.done),
                    Some(Outcome::Integrated { tip: ref t, .. }) if t == target
                );
                if !current || !named {
                    return Err(self.refused(Why::Moved, seen));
                }
                let target = target.clone();
                let mut plan = self.planned(seen, to, Some(tip), &target)?;
                let state = index::open(&repo)?;
                let staged = index::staged(&state);
                let wanted = Some(blobs::tree_of(&repo, &target)?);
                let mut files = index::Files::of(&repo, &state)?;
                let mut stands = Vec::new();
                for h in &plan.held {
                    let file = files.stored(&h.path)?;
                    let at = blobs::version_at(&repo, wanted, &h.path)?;
                    if staged.get(&h.path) == at.as_ref() && file == at {
                        stands.push(h.path.clone());
                    }
                }
                plan.held.retain(|h| !stands.contains(&h.path));
                plan.writes.retain(|w| !stands.contains(w));
                Ok(plan)
            }
            BringTo::Switch { branch, .. } => {
                let tip = head::tip(&repo, &format!("{}{}", head::HEADS, branch.name()))?;
                let target = tip.unwrap_or_else(|| branch.start().id().clone());
                self.planned(seen, to, files_at, &target)
            }
            BringTo::Detach { at, .. } => {
                let at = at.clone();
                self.planned(seen, to, files_at, &at)
            }
        }
    }

    fn bring(&self, plan: BringPlan, key: Option<&RecordKey>) -> Result<Brought, VcsError> {
        let target = plan.target.clone().expect("a planned move has a target");
        let stays = match &plan.to {
            BringTo::BranchTip { .. } | BringTo::Advance { .. } => {
                plan.from == plan.target && plan.set_back.is_none() && plan.writes.is_empty()
            }
            BringTo::Switch { branch, .. } => {
                plan.from == plan.target
                    && plan.seen.on.branch() == Some(branch.name())
                    && plan.seen.edits.is_empty()
            }
            BringTo::Detach { .. } => {
                plan.from == plan.target
                    && plan.seen.on.branch().is_none()
                    && plan.seen.edits.is_empty()
            }
            BringTo::Rewritten { .. } | BringTo::TakeFilesAsEdits => false,
        };
        if stays {
            return Ok(Brought {
                view: self.view()?,
                effect: Effect::none(),
                wrote: Vec::new(),
                edits: EditsOutcome::None,
            });
        }
        if plan.target != plan.from {
            let git = gix_at(&self.dir)?;
            let edited = || plan.seen.edits.iter().map(|e| e.path.as_str());
            unsupported::names_in(&git, plan.from.as_ref(), &target, edited())?;
            blobs::before_a_move(&git, plan.from.as_ref(), &target, edited())?;
        }
        match &plan.to {
            BringTo::BranchTip {
                edits: EditsPolicy::Carry,
            } => return self.bring_carry(plan),
            BringTo::BranchTip {
                edits: EditsPolicy::SetAside,
            } => return self.set_aside(plan, key),
            _ => {}
        }
        let branch = plan.seen.on.branch().cloned();
        let on = |name: RawRefName| On::Branch {
            name,
            tip: Some(target.clone()),
        };
        let advance = |message: &str, leaves: Vec<CommitId>| {
            let name = branch.clone().expect("an advance is on a branch");
            Settle {
                moves: vec![RefMove::branch(&name, plan.from.as_ref(), Some(&target))],
                message: Some(message.to_owned()),
                leaves,
                ..Settle::at(on(name))
            }
        };
        let mut born = None;
        let settle = match &plan.to {
            BringTo::BranchTip { .. } if plan.set_back.is_some() => {
                let name = plan.set_back.clone().expect("a set-back names its branch");
                Settle::at(on(name))
            }
            BringTo::BranchTip { .. } => Settle {
                files_at: plan.from.clone(),
                message: Some("rwv: files brought to the branch".to_owned()),
                ..Settle::at(plan.seen.on.clone())
            },
            BringTo::Advance {
                warrant: MoveWarrant::Kept(_),
                ..
            } => advance("rwv: moved", plan.from.iter().cloned().collect()),
            BringTo::Advance { .. } => {
                advance(&format!("merge {target}: Fast-forward"), Vec::new())
            }
            BringTo::Rewritten { .. } => {
                advance("rwv: rewritten", plan.from.iter().cloned().collect())
            }
            BringTo::Switch { branch, .. } => {
                let repo = gix_at(&self.dir)?;
                let name = branch.name().clone();
                let exists = head::tip(&repo, &format!("{}{name}", head::HEADS))?.is_some();
                if !exists {
                    born = Some(Effect::Branch {
                        name: name.clone(),
                        from: None,
                        to: Some(target.clone()),
                    });
                }
                Settle {
                    moves: match exists {
                        true => Vec::new(),
                        false => vec![RefMove::branch(&name, None, Some(&target))],
                    },
                    ..Settle::at(on(name))
                }
            }
            BringTo::Detach { .. } => Settle::at(On::Detached { at: target.clone() }),
            BringTo::TakeFilesAsEdits => {
                head::record_head(
                    &gix_at(&self.dir)?,
                    plan.from.as_ref(),
                    Some(&target),
                    "rwv: files taken as they stand",
                )?;
                return Ok(Brought {
                    view: self.view()?,
                    effect: Effect::none(),
                    wrote: Vec::new(),
                    edits: EditsOutcome::None,
                });
            }
        };
        self.brought(&plan, key, settle, born)
    }

    fn commit(
        &self,
        seen: &CheckoutView,
        what: CommitWhat,
        message: &str,
        notes: &[Annotation],
        key: Option<&RecordKey>,
    ) -> Result<Committed, VcsError> {
        if what == CommitWhat::Composed {
            return integrate::conclude(self.at()?, seen, message, notes, key);
        }
        self.at()?.startable(seen)?;
        let message = crate::git::shared::with_trailers(message, notes);
        self.commit_onto(seen, &what, message, key)
    }

    fn recover(&self, _seen: &CheckoutView, _how: RecoverHow) -> Result<Recovered, VcsError> {
        Ok(Recovered::NothingWritten { view: self.view()? })
    }

    fn keep_edits(&self, seen: &CheckoutView) -> Result<Option<(BackupWitness, Effect)>, VcsError> {
        records::keep_files(self.store.id(), &self.dir, seen, None, &[])
    }

    fn refuse_edits_it_cannot_move(
        &self,
        seen: &CheckoutView,
        to: &CommitId,
    ) -> Result<(), VcsError> {
        let repo = gix_at(&self.dir)?;
        unsettled::refuse_somebodys(&repo, seen.on.commit(), Some(to))?;
        let state = index::open(&repo)?;
        let mut converter = Converter::beside(&repo, &state)?;
        let mut files = index::Files::of(&repo, &state)?;
        for edit in seen.edits.iter().filter(|edit| edit.is_tracked()) {
            if converter.held_already(&edit.path)?.is_none() {
                files.entry(&edit.path)?;
            }
        }
        Ok(())
    }

    fn uncompared(
        &self,
        _seen: &CheckoutView,
        paths: &[String],
    ) -> Result<UncomparedPaths, VcsError> {
        status::uncompared(&gix_at(&self.dir)?, paths)
    }

    fn ignored(&self) -> Result<Vec<String>, VcsError> {
        status::ignored(&gix_at(&self.dir)?)
    }

    fn conflicts(&self, seen: &CheckoutView) -> Result<Vec<Conflict>, VcsError> {
        integrate::conflicts(&self.dir, seen)
    }

    fn picks(&self, _path: &str, text: &str) -> Result<Option<[String; 2]>, VcsError> {
        use crate::git::shared::{halves, DEFAULT_SIZE};
        let halves = halves(text, DEFAULT_SIZE, true).or_else(|| halves(text, DEFAULT_SIZE, false));
        let replaying = stops::kind(&self.private_dir) == Some(StoppedKind::Replay);
        Ok(halves.map(|[head, other]| match replaying {
            true => [other, head],
            false => [head, other],
        }))
    }

    fn read_backup(
        &self,
        seen: &CheckoutView,
        name: &BackupName,
        read: BackupRead,
    ) -> Result<BackupReading, VcsError> {
        self.read_backup_in(seen, name, read)
    }

    fn anchor_backups(&self, _seen: &CheckoutView) -> Result<(CheckoutView, Effect), VcsError> {
        let effect = self.anchor()?;
        Ok((self.view()?, effect))
    }

    fn restore_backup(
        &self,
        seen: &CheckoutView,
        name: &BackupName,
        what: BackupRestore,
    ) -> Result<RestoredBackup, VcsError> {
        self.restore_backup_in(seen, name, &what)
    }

    fn integrate(&self, seen: &CheckoutView, how: Integration) -> Result<Integrated, VcsError> {
        integrate::integrate(self.at()?, seen, how)
    }

    fn resume(&self, seen: &CheckoutView) -> Result<Resumed, VcsError> {
        let carry = StoppedKind::Carry;
        match seen.stopped.as_ref().is_some_and(|s| s.kind == carry) {
            true => self.resume_carry(seen),
            false => integrate::resume(self.at()?, seen, &mut |said| eprintln!("{said}")),
        }
    }

    fn release_unreachable(&self, _holder: &Holder) -> Result<Option<CheckoutView>, VcsError> {
        Ok(None)
    }

    fn discard_captured(
        &self,
        changes: &[(&Path, &[u8])],
    ) -> Result<(Vec<DiscardOutcome>, CheckoutView), VcsError> {
        let repo = gix_at(&self.dir)?;
        let on = head::on(&repo)?;
        let committed = match on.commit() {
            Some(at) => index::entries_of(&repo, at)?,
            None => index::Entries::new(),
        };
        let staged = index::staged(&index::open(&repo)?);
        let mut outcomes = Vec::new();
        for (path, captured) in changes {
            let name = crate::path_spelling::weave_relative(path);
            if staged.get(&name) != committed.get(&name) {
                outcomes.push(DiscardOutcome::HoldsUncapturedChange);
                continue;
            }
            let file = self.dir.join(path);
            let elsewhere = index::cut_off_by(&self.dir, &name).is_some();
            if elsewhere || std::fs::read(&file).ok().as_deref() != Some(*captured) {
                outcomes.push(DiscardOutcome::ChangedSinceCapture);
                continue;
            }
            match committed.get(&name) {
                Some((mode, id)) => {
                    let mut converter = Converter::of_checkout(&repo)?;
                    whole::write_file(&repo, &mut converter, &file, &name, *mode, *id)?;
                }
                None => std::fs::remove_file(&file).or_failed("remove a file")?,
            }
            outcomes.push(DiscardOutcome::Discarded);
        }
        Ok((outcomes, self.view()?))
    }

    fn stage(&self, staging: Staging<'_>) -> Result<CheckoutView, VcsError> {
        let repo = gix_at(&self.dir)?;
        index::stage(&repo, head::on(&repo)?.commit(), staging)?;
        self.view()
    }

    fn tracked(&self) -> Result<Vec<TrackedFile>, VcsError> {
        use crate::vcs::TrackedFileKind;
        use gix::index::entry::Mode;
        let repo = gix_at(&self.dir)?;
        Ok(index::staged(&index::open(&repo)?)
            .into_iter()
            .map(|(path, (mode, _))| TrackedFile {
                path,
                kind: match mode {
                    Mode::SYMLINK => TrackedFileKind::Symlink,
                    Mode::COMMIT => TrackedFileKind::NestedRepository,
                    mode => TrackedFileKind::File {
                        executable: mode == Mode::FILE_EXECUTABLE,
                    },
                },
            })
            .collect())
    }

    fn next_commit_version(&self, path: &str) -> Result<Option<String>, VcsError> {
        index::next_commit_version(&gix_at(&self.dir)?, path)
    }

    fn place(
        &self,
        placer: &mut dyn Placer,
        only: &[String],
    ) -> Result<(Placed, CheckoutView), VcsError> {
        Ok((placing::over(&self.dir, placer, only)?, self.view()?))
    }
}

#[cfg(test)]
mod tests;
