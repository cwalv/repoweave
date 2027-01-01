use super::{git_command, head_log_newest_first, ids_among_words, Absent, GitVcs};
use crate::vcs::{
    Busy, BusyBy, CheckoutView, CommitId, ConflictKind, Edit, EditKind, NotCompared, On, Operation,
    RawRefName, Settled, Standing, Stopped, StoppedKind, Unknown, VcsError,
};
use crate::whose::facts::Digest;
use std::path::Path;

/// The paths a checkout's view reads, resolved when its handle was opened.
pub(super) struct Layout<'a> {
    pub dir: &'a Path,
    pub private_dir: &'a Path,
    pub common_dir: &'a Path,
}

pub(super) fn read(at: &Layout) -> Result<CheckoutView, VcsError> {
    let reftable = at.common_dir.join("reftable").is_dir();
    let stopped = stopped(at, reftable)?;
    let status = status(at.dir)?;
    let on = match symbolic_head(at, reftable)? {
        Some(name) => On::Branch {
            name,
            tip: status.head.clone(),
        },
        None => On::Detached {
            at: status.head.clone().ok_or_else(|| {
                VcsError::command_failed(
                    vec!["status".to_owned(), "--porcelain=v2".to_owned()],
                    at.dir,
                    "HEAD names no branch and no commit".to_owned(),
                )
            })?,
        },
    };
    let stopped = match stopped {
        Some(stopped) => Some(stopped),
        None => recorded_stop(at, &on)?,
    };
    let replaying = matches!(&stopped, Some(s) if s.kind == StoppedKind::Replay);
    let mut edits = status.edits(replaying);
    for (path, why) in not_compared(at.dir)? {
        if !edits.iter().any(|edit| edit.path == path) {
            edits.push(Edit {
                path,
                kind: EditKind::NotCompared(why),
                next_commit: false,
                file: false,
                marker_lines: Vec::new(),
            });
        }
    }
    if stopped.is_some() {
        for (path, line) in GitVcs::staged_marker_lines(at.dir)? {
            if let Some(edit) = edits.iter_mut().find(|edit| edit.path == path) {
                edit.marker_lines.push(line);
            }
        }
    }
    let standing = standing(at, reftable, &on, &stopped, &edits)?;
    let behind = match &standing {
        Standing::Behind { files_at } => {
            Some(super::path_standings(at.dir, Some(files_at)).map_err(|e| format!("{e:#}")))
        }
        _ => None,
    };
    let (interrupted, rwv_busy) = super::bracket::observe(at.private_dir);
    Ok(CheckoutView {
        on,
        standing,
        edits,
        stopped,
        interrupted,
        busy: rwv_busy.or_else(|| busy(at.private_dir)),
        behind,
        left: branch_left(at, reftable)?,
        recorded_elsewhere: recorded_elsewhere(at),
        unanchored: super::restore_backup::unanchored(at.dir, at.private_dir)?
            .into_iter()
            .map(|backup| crate::vcs::BackupName::new(backup.name))
            .collect(),
    })
}

pub(super) fn reports_edits(dir: &Path) -> Result<bool, VcsError> {
    Ok(!status(dir)?.records.is_empty())
}

/// The branch named by the newest switch in the checkout's `HEAD` log, as
/// git's `@{-1}` reads it.
fn branch_left(at: &Layout, reftable: bool) -> Result<Option<RawRefName>, VcsError> {
    if reftable {
        let left = GitVcs::run_trimmed(["rev-parse", "--symbolic-full-name", "@{-1}"], at.dir)
            .unwrap_or_default();
        return Ok(left
            .strip_prefix(super::LOCAL_BRANCH_NAMESPACE)
            .map(RawRefName::new));
    }
    let Ok(log) = std::fs::read_to_string(at.private_dir.join("logs").join("HEAD")) else {
        return Ok(None);
    };
    Ok(log
        .lines()
        .rev()
        .find_map(|line| {
            line.split_once('\t')?
                .1
                .strip_prefix("checkout: moving from ")?
                .split_once(" to ")
                .map(|(from, _)| from)
        })
        .filter(|from| CommitId::parse(from).is_err())
        .map(RawRefName::new))
}

fn recorded_elsewhere(at: &Layout) -> Option<std::path::PathBuf> {
    let super::GitDirLink::Linked(registration) = super::git_dir_link(at.dir)? else {
        return None;
    };
    let recorded = std::fs::read_to_string(registration.join("gitdir")).ok()?;
    let recorded = registration
        .join(super::printed_path(recorded.trim()))
        .parent()?
        .to_path_buf();
    (!super::same_location(&recorded, at.dir)).then_some(recorded)
}

pub(super) fn symbolic_head(at: &Layout, reftable: bool) -> Result<Option<RawRefName>, VcsError> {
    let full = if reftable {
        GitVcs::run_trimmed_or_absent(["symbolic-ref", "-q", "HEAD"], at.dir, Absent::Revision)?
    } else {
        let head = at.private_dir.join("HEAD");
        let text = std::fs::read_to_string(&head)
            .map_err(|source| VcsError::io(format!("failed to read {}", head.display()), source))?;
        text.trim()
            .strip_prefix("ref:")
            .map(|r| r.trim().to_owned())
    };
    full.map(|full| GitVcs::local_branch_name_from_full_ref(&full, at.dir))
        .transpose()
}

struct Status {
    head: Option<CommitId>,
    records: Vec<Record>,
}

enum Record {
    Ordinary {
        xy: [u8; 2],
        path: String,
    },
    Moved {
        xy: [u8; 2],
        path: String,
        from: String,
    },
    Unmerged {
        xy: [u8; 2],
        nested: bool,
        path: String,
    },
    Untracked(String),
}

/// Decoded lossily: a path git cannot spell in UTF-8 still stands as an
/// edit, and that must not become an error.
fn lossy(dir: &Path, args: &[&str]) -> Result<String, VcsError> {
    let out = git_command()
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| VcsError::io(format!("failed to spawn git {args:?}"), e))?;
    if !out.status.success() {
        return Err(VcsError::command_failed(
            args.iter().map(|arg| (*arg).to_owned()).collect(),
            dir,
            String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn status(dir: &Path) -> Result<Status, VcsError> {
    let stdout = lossy(
        dir,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
        ],
    )?;
    let mut fields = stdout.split('\0').filter(|field| !field.is_empty());
    let mut head = None;
    let mut records = Vec::new();
    while let Some(field) = fields.next() {
        let xy = |columns: &str| -> [u8; 2] {
            let b = columns.as_bytes();
            [
                b.first().copied().unwrap_or(b'.'),
                b.get(1).copied().unwrap_or(b'.'),
            ]
        };
        if let Some(oid) = field.strip_prefix("# branch.oid ") {
            head = CommitId::parse(oid).ok();
        } else if let Some(rest) = field.strip_prefix("1 ") {
            let parts: Vec<&str> = rest.splitn(8, ' ').collect();
            if let [columns, .., path] = parts[..] {
                records.push(Record::Ordinary {
                    xy: xy(columns),
                    path: path.to_owned(),
                });
            }
        } else if let Some(rest) = field.strip_prefix("2 ") {
            let parts: Vec<&str> = rest.splitn(9, ' ').collect();
            let from = fields.next().unwrap_or_default().to_owned();
            if let [columns, .., path] = parts[..] {
                records.push(Record::Moved {
                    xy: xy(columns),
                    path: path.to_owned(),
                    from,
                });
            }
        } else if let Some(rest) = field.strip_prefix("u ") {
            let parts: Vec<&str> = rest.splitn(10, ' ').collect();
            if let [columns, sub, .., path] = parts[..] {
                records.push(Record::Unmerged {
                    xy: xy(columns),
                    nested: sub.starts_with('S'),
                    path: path.to_owned(),
                });
            }
        } else if let Some(path) = field.strip_prefix("? ") {
            records.push(Record::Untracked(path.to_owned()));
        }
    }
    Ok(Status { head, records })
}

impl Status {
    fn edits(&self, replaying: bool) -> Vec<Edit> {
        let mut edits = Vec::new();
        for record in &self.records {
            match record {
                Record::Ordinary { xy, path } => edits.push(Edit {
                    path: path.clone(),
                    kind: changed(*xy),
                    next_commit: xy[0] != b'.',
                    file: xy[1] != b'.',
                    marker_lines: Vec::new(),
                }),
                Record::Moved { xy, path, from } => {
                    edits.push(Edit {
                        path: path.clone(),
                        kind: EditKind::Added,
                        next_commit: xy[0] != b'.',
                        file: xy[1] != b'.',
                        marker_lines: Vec::new(),
                    });
                    if xy.contains(&b'R') {
                        edits.push(Edit {
                            path: from.clone(),
                            kind: EditKind::Removed,
                            next_commit: xy[0] == b'R',
                            file: xy[1] == b'R',
                            marker_lines: Vec::new(),
                        });
                    }
                }
                Record::Unmerged { xy, nested, path } => edits.push(Edit {
                    path: path.clone(),
                    kind: EditKind::Unresolved(conflict(*xy, *nested, replaying)),
                    next_commit: true,
                    file: true,
                    marker_lines: Vec::new(),
                }),
                Record::Untracked(path) => edits.push(Edit {
                    path: path.clone(),
                    kind: EditKind::Untracked,
                    next_commit: false,
                    file: true,
                    marker_lines: Vec::new(),
                }),
            }
        }
        edits
    }
}

fn changed(xy: [u8; 2]) -> EditKind {
    if xy.contains(&b'A') {
        EditKind::Added
    } else if xy.contains(&b'D') {
        EditKind::Removed
    } else {
        EditKind::Changed
    }
}

/// Git's two sides are the commit HEAD stood on and the one merged in; a
/// rebase stands on the commit replayed onto, so the checkout's own side is
/// git's "theirs" there.
fn conflict(xy: [u8; 2], nested: bool, replaying: bool) -> ConflictKind {
    if nested {
        return ConflictKind::Nested;
    }
    let (deleted_by_head_side, deleted_by_other_side) = match replaying {
        false => (ConflictKind::DeletedByYou, ConflictKind::DeletedByIncoming),
        true => (ConflictKind::DeletedByIncoming, ConflictKind::DeletedByYou),
    };
    let (added_by_head_side, added_by_other_side) = match replaying {
        false => (ConflictKind::AddedByYou, ConflictKind::AddedByIncoming),
        true => (ConflictKind::AddedByIncoming, ConflictKind::AddedByYou),
    };
    match &xy {
        b"UU" => ConflictKind::Content,
        b"AA" => ConflictKind::AddedBoth,
        b"DU" => deleted_by_head_side,
        b"UD" => deleted_by_other_side,
        b"DD" => ConflictKind::DeletedBoth,
        b"AU" => added_by_head_side,
        b"UA" => added_by_other_side,
        _ => ConflictKind::Content,
    }
}

/// Index entries git is told not to compare with their files: marked
/// assume-unchanged, or skip-worktree with a file standing at the path.
fn not_compared(dir: &Path) -> Result<Vec<(String, NotCompared)>, VcsError> {
    let listing = lossy(dir, &["ls-files", "-v", "-z"])?;
    Ok(listing
        .split('\0')
        .filter_map(|record| {
            let (tag, path) = record.split_once(' ')?;
            let assumed = tag.chars().all(|c| c.is_ascii_lowercase());
            let skipped = tag.eq_ignore_ascii_case("s");
            let why = match (skipped, assumed) {
                (true, _) if dir.join(path).symlink_metadata().is_ok() => NotCompared::Skipped,
                (true, _) => return None,
                (false, true) => NotCompared::Assumed,
                (false, false) => return None,
            };
            Some((path.to_owned(), why))
        })
        .collect())
}

/// The operation git's own state files in `private_dir` say is stopped.
pub(super) fn marker(private_dir: &Path) -> Option<StoppedKind> {
    let has = |name: &str| private_dir.join(name).exists();
    if has("rebase-merge") || has("rebase-apply") {
        Some(StoppedKind::Replay)
    } else if has("MERGE_HEAD") {
        Some(StoppedKind::Merge)
    } else if has("CHERRY_PICK_HEAD") {
        Some(StoppedKind::Copy)
    } else if has("REVERT_HEAD") {
        Some(StoppedKind::Undo)
    } else if has("BISECT_LOG") {
        Some(StoppedKind::Search)
    } else {
        sequenced(private_dir)
    }
}

/// A cherry-pick or revert of several commits whose stop the operator
/// committed: git keeps its sequence, and the operation stands until it is
/// continued or canceled.
pub(super) fn sequenced(private_dir: &Path) -> Option<StoppedKind> {
    let todo = std::fs::read_to_string(private_dir.join("sequencer").join("todo")).ok()?;
    let command = todo
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))?
        .split_whitespace()
        .next()?;
    match command {
        "pick" | "p" => Some(StoppedKind::Copy),
        "revert" | "r" => Some(StoppedKind::Undo),
        _ => None,
    }
}

pub(super) fn stopped(at: &Layout, reftable: bool) -> Result<Option<Stopped>, VcsError> {
    let private = |name: &str| at.private_dir.join(name);
    let Some(kind) = marker(at.private_dir) else {
        return Ok(None);
    };
    let (label, moves_when_done) = match kind {
        StoppedKind::Replay => {
            let head_name = ["rebase-merge/head-name", "rebase-apply/head-name"]
                .into_iter()
                .find_map(|state| std::fs::read_to_string(private(state)).ok());
            let branch = head_name
                .and_then(|name| GitVcs::local_branch_name_from_full_ref(name.trim(), at.dir).ok());
            ("rebase", branch)
        }
        StoppedKind::Merge => ("merge", symbolic_head(at, reftable)?),
        StoppedKind::Copy => ("cherry-pick", symbolic_head(at, reftable)?),
        StoppedKind::Undo => ("revert", symbolic_head(at, reftable)?),
        StoppedKind::Search => {
            let start = std::fs::read_to_string(private("BISECT_START")).unwrap_or_default();
            let start = start.trim();
            let branch = (!start.is_empty() && CommitId::parse(start).is_err())
                .then(|| RawRefName::new(start));
            ("bisect", branch)
        }
        StoppedKind::Carry | StoppedKind::Other => return Ok(None),
    };
    let stopped_at = match kind {
        StoppedKind::Replay => "rebase-merge/stopped-sha",
        StoppedKind::Merge => "MERGE_HEAD",
        StoppedKind::Copy => "CHERRY_PICK_HEAD",
        StoppedKind::Undo => "REVERT_HEAD",
        StoppedKind::Search | StoppedKind::Carry | StoppedKind::Other => "",
    };
    let at_commit = (!stopped_at.is_empty())
        .then(|| std::fs::read_to_string(private(stopped_at)).ok())
        .flatten()
        .and_then(|text| CommitId::parse(text.trim()).ok());
    let onto = std::fs::read_to_string(private("rebase-merge/onto"))
        .ok()
        .and_then(|text| CommitId::parse(text.trim()).ok());
    let sequence_began = std::fs::read_to_string(private("sequencer/head"))
        .ok()
        .and_then(|text| CommitId::parse(text.trim()).ok());
    let rebase_head = std::fs::read_to_string(private("REBASE_HEAD"))
        .ok()
        .and_then(|text| CommitId::parse(text.trim()).ok());
    let ours =
        super::integrate::read_state(at.private_dir)?.filter(|s| match (s.operation, kind) {
            (Operation::Replay, StoppedKind::Replay) => onto.is_some() && s.onto == onto,
            // `git rebase --quit` where the rebase could not commit a pick
            // leaves that pick standing as a cherry-pick, its CHERRY_PICK_HEAD
            // and REBASE_HEAD naming the same commit.
            (Operation::Replay, StoppedKind::Copy) => {
                at_commit.is_some() && at_commit == rebase_head
            }
            (Operation::Merge, StoppedKind::Merge) => {
                at_commit.as_ref().is_some_and(|at| s.sources.contains(at))
            }
            (Operation::Copy, StoppedKind::Copy) => {
                at_commit.as_ref().is_some_and(|at| s.sources.contains(at))
                    || sequence_began.as_ref() == Some(&s.start)
            }
            _ => false,
        });
    Ok(Some(Stopped {
        kind,
        label: label.to_owned(),
        moves_when_done,
        record: ours.as_ref().map(|s| s.key.clone()),
        hold: None,
        cut_short: ours.as_ref().is_some_and(|s| s.cut_short),
        at: at_commit,
        vcs_said: ours.map(|s| s.vcs_said).unwrap_or_default(),
    }))
}

/// A stop rwv recorded in the checkout's record, while the checkout stands
/// detached where the stop left it.
/// Where HEAD stands, for a checkout nothing is stopped, interrupted, held
/// or recorded in; `None` where any of that is so and only [`read`] says
/// what it is.
pub(super) fn at_rest(at: &Layout) -> Result<Option<On>, VcsError> {
    let reftable = at.common_dir.join("reftable").is_dir();
    if marker(at.private_dir).is_some()
        || super::bracket::read_marker(at.private_dir)?.is_some()
        || busy(at.private_dir).is_some()
        || super::checkout_record::read(at.private_dir)?.is_some()
    {
        return Ok(None);
    }
    let symbolic = symbolic_head(at, reftable)?;
    let known = match (&symbolic, reftable) {
        (_, true) => None,
        (Some(name), false) => ref_file_commit(at, name.as_str()),
        (None, false) => std::fs::read_to_string(at.private_dir.join("HEAD"))
            .ok()
            .and_then(|text| CommitId::parse(text.trim()).ok()),
    };
    let commit = match known {
        Some(commit) => Some(commit),
        None => GitVcs::run_trimmed_or_absent(
            ["rev-parse", "--verify", "-q", "HEAD"],
            at.dir,
            Absent::Revision,
        )?
        .map(|id| CommitId::parse(&id))
        .transpose()
        .map_err(|e| VcsError::unreadable(at.dir.to_path_buf(), format!("{e:#}")))?,
    };
    Ok(match (symbolic, commit) {
        (Some(name), tip) => Some(On::Branch { name, tip }),
        (None, Some(at)) => Some(On::Detached { at }),
        (None, None) => None,
    })
}

/// The commit a local branch names, read from its loose ref file or the
/// packed refs; `None` where neither holds it and git must be asked.
fn ref_file_commit(at: &Layout, branch: &str) -> Option<CommitId> {
    let full = format!("{}{branch}", super::LOCAL_BRANCH_NAMESPACE);
    if let Ok(text) = std::fs::read_to_string(at.common_dir.join(&full)) {
        return CommitId::parse(text.trim()).ok();
    }
    std::fs::read_to_string(at.common_dir.join("packed-refs"))
        .ok()?
        .lines()
        .find_map(|line| {
            let (id, name) = line.split_once(' ')?;
            (name == full).then(|| CommitId::parse(id).ok()).flatten()
        })
}

pub(super) fn recorded_stop(at: &Layout, on: &On) -> Result<Option<Stopped>, VcsError> {
    use super::checkout_record::RecordBody;
    let Some(record) = super::checkout_record::read(at.private_dir)? else {
        return Ok(None);
    };
    let Some(stop) = &record.stop else {
        return Ok(None);
    };
    let (kind, label, branch, stands) = match &record.body {
        RecordBody::Carry { branch, at, .. } => {
            (StoppedKind::Carry, "carry", branch.clone(), at.clone())
        }
        RecordBody::RestoredBackup { at, branch, .. } => (
            StoppedKind::Carry,
            "carry",
            branch.as_str().to_owned(),
            at.as_str().to_owned(),
        ),
        RecordBody::SetAside { stands_on, .. } => match stop {
            super::checkout_record::StoredHold::SetBack { branch } => (
                StoppedKind::Carry,
                "carry",
                branch.as_str().to_owned(),
                stands_on.as_str().to_owned(),
            ),
            _ => return Ok(None),
        },
    };
    if !matches!(on, On::Detached { at } if at.as_str() == stands) {
        return Ok(None);
    }
    Ok(Some(Stopped {
        kind,
        label: label.to_owned(),
        moves_when_done: Some(RawRefName::new(branch)),
        record: Some(crate::vcs::RecordKey::Checkout {
            dir: at.dir.to_path_buf(),
            id: record.id,
        }),
        hold: Some(stop.hold()),
        cut_short: false,
        at: None,
        vcs_said: String::new(),
    }))
}

/// The checkout's own record of its moves is the newest entry of its `HEAD`
/// log, which every move made in this checkout appends to and a move of its
/// branch made from another checkout does not.
fn standing(
    at: &Layout,
    reftable: bool,
    on: &On,
    stopped: &Option<Stopped>,
    edits: &[Edit],
) -> Result<Standing, VcsError> {
    let (On::Branch {
        tip: Some(head), ..
    }
    | On::Detached { at: head }) = on
    else {
        return Ok(Standing::Current { recorded: true });
    };
    let newest = files_last_brought_to(at, reftable, on)?;
    let merging = matches!(stopped, Some(s) if s.kind == StoppedKind::Merge);
    let recorded = match newest {
        Some(newest) => Some(newest),
        None if merging => std::fs::read_to_string(at.private_dir.join("ORIG_HEAD"))
            .ok()
            .and_then(|id| CommitId::parse(id.trim()).ok()),
        None => stopped
            .as_ref()
            .filter(|s| s.kind != StoppedKind::Copy || s.at.is_some())
            .and_then(|s| s.record.as_ref())
            .and_then(|key| {
                super::integrate::read_state(at.private_dir)
                    .ok()
                    .flatten()
                    .filter(|state| &state.key == key)
            })
            .and_then(|state| state.stood),
    };
    match recorded {
        Some(files_at) if files_at == *head => Ok(Standing::Current { recorded: true }),
        Some(files_at) => match super::index_has_entries(at.dir)? {
            true => Ok(Standing::Behind { files_at }),
            false => Ok(Standing::Current { recorded: true }),
        },
        None if !edits.iter().any(|edit| edit.kind != EditKind::Untracked) => {
            Ok(Standing::Current { recorded: false })
        }
        None => Ok(Standing::Unknown(match recording_off(at.dir)? {
            true => Unknown::RecordingOff,
            false => Unknown::RecordLost,
        })),
    }
}

/// Whether the checkout is at rest and the newest entry of its `HEAD` log
/// is the commit it stands on, which is what [`standing`] reads as current
/// without looking at edits.
pub(super) fn files_stand_at_head(at: &Layout) -> Result<bool, VcsError> {
    let Some(on) = at_rest(at)? else {
        return Ok(false);
    };
    let (On::Branch {
        tip: Some(head), ..
    }
    | On::Detached { at: head }) = &on
    else {
        return Ok(true);
    };
    let newest = files_last_brought_to(at, at.common_dir.join("reftable").is_dir(), &on)?;
    Ok(newest.as_ref() == Some(head))
}

pub(super) fn settled(at: &Layout) -> Option<Settled> {
    let asks_git = at.common_dir.join("reftable").is_dir();
    if asks_git || !files_stand_at_head(at).ok()? {
        return None;
    }
    let on = at_rest(at).ok()??;
    let mut index = std::fs::File::open(at.private_dir.join("index")).ok()?;
    let (_, marked) = Digest::of_all(&mut index).ok()?;
    Some(Settled { on, marked })
}

/// One entry of a checkout's `HEAD` log: the commit it moved from (`None`
/// where it names none or the log does not say), the commit it moved to
/// (`None` where it records the ref's removal), and whether git recorded it
/// with no message.
pub(super) struct HeadLogged {
    pub from: Option<CommitId>,
    pub to: Option<CommitId>,
    pub bare: bool,
}

/// The commit the files were last brought to, by the checkout's `HEAD` log
/// read newest first. An entry recording the ref's removal is passed over,
/// as `log -g` does. On a branch, an entry with no message that moves from a
/// commit is passed over too, and the files stand where it moved from: git's
/// own commands write a message with every move they make, so such an entry
/// is a bare ref write made in this checkout (`git update-ref` or
/// `git symbolic-ref` with no `-m`), which writes no file.
fn files_last_brought_to(
    at: &Layout,
    reftable: bool,
    on: &On,
) -> Result<Option<CommitId>, VcsError> {
    let attached = matches!(on, On::Branch { .. });
    let entries = head_log(at.dir, at.private_dir, reftable, attached)?;
    Ok(brought_to(entries, attached))
}

/// The entries of a checkout's `HEAD` log, newest first.
pub(super) fn head_log(
    dir: &Path,
    private_dir: &Path,
    reftable: bool,
    attached: bool,
) -> Result<Vec<HeadLogged>, VcsError> {
    match reftable {
        true => head_log_newest_first(dir, attached),
        false => Ok(logged_newest_first(&private_dir.join("logs").join("HEAD"))),
    }
}

pub(super) fn brought_to(entries: Vec<HeadLogged>, attached: bool) -> Option<CommitId> {
    let mut stood = None;
    for entry in entries {
        let Some(to) = entry.to else {
            continue;
        };
        match (attached && entry.bare, entry.from) {
            (true, Some(from)) => stood = Some(from),
            _ => return Some(to),
        }
    }
    stood
}

pub(super) fn logged_newest_first(log: &Path) -> Vec<HeadLogged> {
    let Ok(text) = std::fs::read(log).map(ids_among_words) else {
        return Vec::new();
    };
    let named = |id: CommitId| Some(id).filter(|id| !id.as_str().bytes().all(|b| b == b'0'));
    text.lines()
        .rev()
        .filter_map(|line| {
            let (values, message) = line.split_once('\t').unwrap_or((line, ""));
            let mut ids = values.split(' ').map(CommitId::parse);
            let (Some(Ok(from)), Some(Ok(to))) = (ids.next(), ids.next()) else {
                return None;
            };
            Some(HeadLogged {
                from: named(from),
                to: named(to),
                bare: message.is_empty(),
            })
        })
        .collect()
}

fn recording_off(dir: &Path) -> Result<bool, VcsError> {
    let setting = GitVcs::run_trimmed_or_absent(
        ["config", "--get", "core.logAllRefUpdates"],
        dir,
        Absent::ConfigKey,
    )?;
    Ok(matches!(
        setting.as_deref(),
        Some("false" | "no" | "off" | "0")
    ))
}

pub(super) fn busy(private_dir: &Path) -> Option<Busy> {
    let mark = private_dir.join("index.lock");
    let meta = mark.symlink_metadata().ok()?;
    let run = crate::writer::run_that_laid(&mark);
    Some(Busy {
        since: meta.modified().ok(),
        mark: run.is_none().then_some(mark),
        by: run.unwrap_or(BusyBy::VcsMark),
    })
}

#[cfg(test)]
mod tests {
    use super::super::{git_command_in_test, GitVcs};
    use crate::vcs::{
        BusyBy, CheckoutView, ConflictKind, EditKind, NotCompared, On, Standing, StoppedKind,
        Unknown, Vcs,
    };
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

    fn git_may_fail(dir: &Path, args: &[&str]) {
        git_command_in_test()
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
    }

    fn repo(root: &Path) -> PathBuf {
        let dir = root.join("repo");
        std::fs::create_dir(&dir).unwrap();
        git(&dir, &["init", "-q", "--initial-branch=main"]);
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(dir.join(name), format!("{name}\n")).unwrap();
        }
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "base"]);
        dir
    }

    fn view(dir: &Path) -> CheckoutView {
        GitVcs.open(dir).unwrap().view().unwrap()
    }

    fn kind_of(view: &CheckoutView, path: &str) -> Option<EditKind> {
        view.edits
            .iter()
            .find(|edit| edit.path == path)
            .map(|edit| edit.kind.clone())
    }

    fn at_rest(dir: &Path) -> Option<On> {
        GitVcs.open(dir).unwrap().at_rest().unwrap()
    }

    #[test]
    fn a_checkout_at_rest_reads_where_head_stands_as_the_whole_view_does() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        assert_eq!(at_rest(&dir), Some(view(&dir).on));

        git(&dir, &["pack-refs", "--all"]);
        assert_eq!(at_rest(&dir), Some(view(&dir).on));

        git(&dir, &["checkout", "-q", "--detach"]);
        assert_eq!(at_rest(&dir), Some(view(&dir).on));

        git(&dir, &["checkout", "-q", "--orphan", "fresh"]);
        assert_eq!(at_rest(&dir), Some(view(&dir).on));
        assert!(matches!(at_rest(&dir), Some(On::Branch { tip: None, .. })));
    }

    #[test]
    fn a_checkout_stopped_in_an_operation_is_not_at_rest() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        git(&dir, &["checkout", "-q", "-b", "other"]);
        std::fs::write(dir.join("a.txt"), "other\n").unwrap();
        git(&dir, &["commit", "-qam", "other"]);
        git(&dir, &["checkout", "-q", "main"]);
        std::fs::write(dir.join("a.txt"), "main\n").unwrap();
        git(&dir, &["commit", "-qam", "main"]);
        git_may_fail(&dir, &["merge", "other"]);

        assert!(view(&dir).stopped.is_some());
        assert_eq!(at_rest(&dir), None);
    }

    #[test]
    fn a_clean_checkout_on_a_branch_reads_current_with_no_edits() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        let read = view(&dir);
        assert_eq!(
            read.on,
            On::Branch {
                name: crate::vcs::RawRefName::new("main"),
                tip: Some(crate::vcs::CommitId::parse(&git(&dir, &["rev-parse", "HEAD"])).unwrap()),
            }
        );
        assert_eq!(read.standing, Standing::Current { recorded: true });
        assert!(read.edits.is_empty());
        assert_eq!(
            (read.stopped, read.interrupted, read.busy),
            (None, None, None)
        );
    }

    #[test]
    fn each_edit_reads_as_its_kind() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        std::fs::write(dir.join("a.txt"), "changed\n").unwrap();
        std::fs::remove_file(dir.join("b.txt")).unwrap();
        git(&dir, &["mv", "c.txt", "moved.txt"]);
        std::fs::write(dir.join("new.txt"), "new\n").unwrap();
        git(&dir, &["add", "new.txt"]);
        std::fs::create_dir(dir.join("loose")).unwrap();
        std::fs::write(dir.join("loose/u.txt"), "u\n").unwrap();
        let read = view(&dir);
        assert_eq!(kind_of(&read, "a.txt"), Some(EditKind::Changed));
        assert_eq!(kind_of(&read, "b.txt"), Some(EditKind::Removed));
        assert_eq!(kind_of(&read, "moved.txt"), Some(EditKind::Added));
        assert_eq!(kind_of(&read, "c.txt"), Some(EditKind::Removed));
        assert_eq!(kind_of(&read, "new.txt"), Some(EditKind::Added));
        assert_eq!(kind_of(&read, "loose/u.txt"), Some(EditKind::Untracked));
        assert_eq!(read.tracked_paths().len(), read.reported_paths().len() - 1);
    }

    #[test]
    fn a_path_git_is_told_not_to_compare_is_an_edit_no_dirt_check_reports() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        git(&dir, &["update-index", "--assume-unchanged", "a.txt"]);
        git(&dir, &["update-index", "--skip-worktree", "b.txt"]);
        git(&dir, &["update-index", "--skip-worktree", "c.txt"]);
        std::fs::remove_file(dir.join("c.txt")).unwrap();
        let read = view(&dir);
        assert_eq!(
            kind_of(&read, "a.txt"),
            Some(EditKind::NotCompared(NotCompared::Assumed))
        );
        assert_eq!(
            kind_of(&read, "b.txt"),
            Some(EditKind::NotCompared(NotCompared::Skipped))
        );
        assert_eq!(kind_of(&read, "c.txt"), None);
        assert!(!read.reports_edits());
    }

    #[test]
    fn a_view_read_writes_nothing_into_the_index() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        let index = dir.join(".git/index");
        let before = std::fs::read(&index).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(dir.join("a.txt"), "a.txt\n").unwrap();
        view(&dir);
        assert_eq!(std::fs::read(&index).unwrap(), before);
    }

    #[test]
    fn a_branch_with_no_commit_reads_with_no_tip_and_a_detached_head_by_its_commit() {
        let tmp = crate::tempdir().unwrap();
        let empty = tmp.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        git(&empty, &["init", "-q", "--initial-branch=main"]);
        assert_eq!(
            view(&empty).on,
            On::Branch {
                name: crate::vcs::RawRefName::new("main"),
                tip: None
            }
        );
        let dir = repo(tmp.path());
        git(&dir, &["checkout", "-q", "--detach"]);
        assert!(matches!(view(&dir).on, On::Detached { .. }));
        git(&dir, &["checkout", "-q", "-b", "(detached)"]);
        assert!(matches!(&view(&dir).on, On::Branch { name, .. } if name.as_str() == "(detached)"));
    }

    fn conflicted(tmp: &Path) -> PathBuf {
        let dir = repo(tmp);
        git(&dir, &["checkout", "-q", "-b", "side"]);
        std::fs::write(dir.join("a.txt"), "side\n").unwrap();
        git(&dir, &["rm", "-q", "b.txt"]);
        git(&dir, &["commit", "-q", "-am", "side"]);
        git(&dir, &["checkout", "-q", "main"]);
        std::fs::write(dir.join("a.txt"), "main\n").unwrap();
        std::fs::write(dir.join("b.txt"), "main\n").unwrap();
        git(&dir, &["commit", "-q", "-am", "main"]);
        dir
    }

    #[test]
    fn a_stopped_merge_names_its_conflicts_from_the_checkouts_side() {
        let tmp = crate::tempdir().unwrap();
        let dir = conflicted(tmp.path());
        git_may_fail(&dir, &["merge", "-q", "side"]);
        let read = view(&dir);
        let stopped = read.stopped.clone().unwrap();
        assert_eq!(stopped.kind, StoppedKind::Merge);
        assert_eq!(stopped.moves_when_done.unwrap().as_str(), "main");
        assert_eq!(
            kind_of(&read, "a.txt"),
            Some(EditKind::Unresolved(ConflictKind::Content))
        );
        assert_eq!(
            kind_of(&read, "b.txt"),
            Some(EditKind::Unresolved(ConflictKind::DeletedByIncoming))
        );
        assert_eq!(read.unresolved_paths().len(), 2);
    }

    #[test]
    fn a_stopped_replay_names_the_branch_it_moves_and_turns_the_sides() {
        let tmp = crate::tempdir().unwrap();
        let dir = conflicted(tmp.path());
        git(&dir, &["checkout", "-q", "side"]);
        git_may_fail(&dir, &["rebase", "-q", "main"]);
        let read = view(&dir);
        let stopped = read.stopped.clone().unwrap();
        assert_eq!(stopped.kind, StoppedKind::Replay);
        assert_eq!(stopped.moves_when_done.unwrap().as_str(), "side");
        assert!(matches!(read.on, On::Detached { .. }));
        assert_eq!(
            kind_of(&read, "b.txt"),
            Some(EditKind::Unresolved(ConflictKind::DeletedByYou))
        );
    }

    #[test]
    fn a_search_names_the_branch_it_returns_to() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        git(&dir, &["bisect", "start"]);
        let stopped = view(&dir).stopped.unwrap();
        assert_eq!(stopped.kind, StoppedKind::Search);
        assert_eq!(stopped.moves_when_done.unwrap().as_str(), "main");
    }

    #[test]
    fn the_branch_left_is_the_one_the_newest_switch_moved_from() {
        for storage in crate::git::ref_storages() {
            let format = format!("{storage:?}");
            let tmp = crate::tempdir().unwrap();
            let dir = tmp.path().join("repo");
            std::fs::create_dir(&dir).unwrap();
            git(
                &dir,
                &[&["init", "-q", "--initial-branch=main"], storage].concat(),
            );
            git(&dir, &["commit", "-q", "--allow-empty", "-m", "base"]);
            assert_eq!(view(&dir).left, None, "{format}");
            git(&dir, &["switch", "-q", "-c", "feature"]);
            git(&dir, &["commit", "-q", "--allow-empty", "-m", "on feature"]);
            assert_eq!(view(&dir).left.unwrap().as_str(), "main", "{format}");
            git(&dir, &["switch", "-q", "--detach"]);
            git(&dir, &["switch", "-q", "main"]);
            assert_eq!(
                view(&dir).left,
                None,
                "{format}: a detached head is no branch"
            );
        }
    }

    #[test]
    fn a_linked_checkout_moved_by_hand_reads_where_its_store_records_it() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        let linked = tmp.path().join("linked");
        git(
            &dir,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                &linked.to_string_lossy(),
            ],
        );
        assert_eq!(view(&linked).recorded_elsewhere, None);
        assert_eq!(view(&dir).recorded_elsewhere, None);
        let moved = tmp.path().join("moved");
        std::fs::rename(&linked, &moved).unwrap();
        assert_eq!(
            view(&moved)
                .recorded_elsewhere
                .map(|at| crate::path_spelling::CanonicalPath::of(&at)),
            Some(crate::path_spelling::CanonicalPath::of(&linked))
        );
    }

    #[test]
    fn the_vcs_in_use_mark_reads_busy() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        std::fs::write(dir.join(".git/index.lock"), "").unwrap();
        assert_eq!(view(&dir).busy.unwrap().by, BusyBy::VcsMark);
    }

    #[test]
    fn a_logged_removal_of_heads_branch_is_not_where_the_files_stand() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        git(&dir, &["branch", "-m", "main", "renamed"]);
        let log = dir.join(".git").join("logs").join("HEAD");
        let text = std::fs::read_to_string(&log).unwrap();
        let mut lines: Vec<&str> = text.lines().collect();
        lines.pop();
        assert!(lines
            .last()
            .unwrap()
            .contains(" 0000000000000000000000000000000000000000 "));
        std::fs::write(&log, lines.join("\n") + "\n").unwrap();
        std::fs::write(dir.join("a.txt"), "edit\n").unwrap();
        assert_eq!(view(&dir).standing, Standing::Current { recorded: true });
    }

    #[test]
    fn standing_follows_the_checkouts_own_record_of_its_moves() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        let stood = crate::vcs::CommitId::parse(&git(&dir, &["rev-parse", "HEAD"])).unwrap();
        let linked = tmp.path().join("linked");
        git(
            &dir,
            &[
                "worktree",
                "add",
                "-q",
                linked.to_str().unwrap(),
                "-b",
                "feat",
            ],
        );
        std::fs::write(dir.join("a.txt"), "moved\n").unwrap();
        git(&dir, &["commit", "-q", "-am", "moved"]);
        git(&dir, &["update-ref", "refs/heads/feat", "main"]);
        assert_eq!(view(&linked).standing, Standing::Behind { files_at: stood });

        git(&linked, &["reflog", "expire", "--expire=now", "--all"]);
        assert_eq!(
            view(&linked).standing,
            Standing::Unknown(Unknown::RecordLost)
        );
        git(&linked, &["reset", "-q", "--hard"]);
        git(&linked, &["reflog", "expire", "--expire=now", "--all"]);
        assert_eq!(
            view(&linked).standing,
            Standing::Current { recorded: false }
        );
        git(&dir, &["config", "core.logAllRefUpdates", "false"]);
        std::fs::write(linked.join("a.txt"), "edit\n").unwrap();
        assert_eq!(
            view(&linked).standing,
            Standing::Unknown(Unknown::RecordingOff)
        );
    }

    /// A repository on `storage` holding `main` at `base` and two commits
    /// beyond it on `side`, made and left without moving `main`'s files.
    fn with_side_branch(root: &Path, storage: &[&str]) -> (PathBuf, crate::vcs::CommitId) {
        let dir = root.join("repo");
        std::fs::create_dir(&dir).unwrap();
        git(
            &dir,
            &[&["init", "-q", "--initial-branch=main"][..], storage].concat(),
        );
        std::fs::write(dir.join("a.txt"), "base\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "base"]);
        let base = crate::vcs::CommitId::parse(&git(&dir, &["rev-parse", "HEAD"])).unwrap();
        git(&dir, &["switch", "-q", "-c", "side"]);
        for content in ["side one\n", "side two\n"] {
            std::fs::write(dir.join("a.txt"), content).unwrap();
            std::fs::write(dir.join("b.txt"), content).unwrap();
            git(&dir, &["add", "."]);
            git(&dir, &["commit", "-q", "-m", content.trim()]);
        }
        git(&dir, &["switch", "-q", "main"]);
        (dir, base)
    }

    #[test]
    fn a_bare_ref_write_run_in_the_checkout_leaves_its_files_where_they_stood() {
        for storage in super::super::ref_storages() {
            let tmp = crate::tempdir().unwrap();
            let (dir, base) = with_side_branch(tmp.path(), storage);
            git(&dir, &["update-ref", "refs/heads/main", "side~1"]);
            git(&dir, &["update-ref", "refs/heads/main", "side"]);
            assert_eq!(
                view(&dir).standing,
                Standing::Behind {
                    files_at: base.clone()
                },
                "{storage:?}"
            );
            assert!(!GitVcs.open(&dir).unwrap().files_stand_at_head().unwrap());

            git(
                &dir,
                &["update-ref", "-m", "by hand", "refs/heads/main", "side"],
            );
            assert_eq!(
                view(&dir).standing,
                Standing::Current { recorded: true },
                "{storage:?}: an entry with a message is the checkout's own move"
            );
        }
    }

    #[test]
    fn a_bare_symbolic_ref_write_leaves_the_files_on_the_branch_it_left() {
        let tmp = crate::tempdir().unwrap();
        let (dir, base) = with_side_branch(tmp.path(), &[]);
        git(&dir, &["symbolic-ref", "HEAD", "refs/heads/side"]);
        assert_eq!(view(&dir).standing, Standing::Behind { files_at: base });
    }

    #[test]
    fn a_bare_entry_that_names_no_earlier_commit_or_moves_a_detached_head_is_not_behind() {
        let tmp = crate::tempdir().unwrap();
        let (dir, _) = with_side_branch(tmp.path(), &[]);
        let linked = tmp.path().join("linked");
        git(
            &dir,
            &["worktree", "add", "-q", linked.to_str().unwrap(), "side"],
        );
        assert_eq!(view(&linked).standing, Standing::Current { recorded: true });

        git(&dir, &["switch", "-q", "--detach"]);
        git(&dir, &["update-ref", "--no-deref", "HEAD", "side~1"]);
        assert_eq!(view(&dir).standing, Standing::Current { recorded: true });
    }

    fn record_set_back(dir: &Path, body: super::super::checkout_record::RecordBody) {
        use super::super::checkout_record::{fresh_id, write, CheckoutRecord, StoredHold};
        let private = PathBuf::from(git(dir, &["rev-parse", "--absolute-git-dir"]));
        write(
            &private,
            &CheckoutRecord {
                id: fresh_id(),
                stop: Some(StoredHold::SetBack {
                    branch: crate::vcs::RawRefName::new("main"),
                }),
                body,
            },
        )
        .unwrap();
    }

    #[test]
    fn a_walk_away_reads_as_a_carry_set_back_while_the_checkout_stands_where_it_left_it() {
        use super::super::checkout_record::RecordBody;
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        let at = git(&dir, &["rev-parse", "HEAD"]);
        git(&dir, &["checkout", "-q", "--detach"]);
        record_set_back(
            &dir,
            RecordBody::RestoredBackup {
                backup: super::super::backup::BackupRef {
                    name: "main/carry-x".into(),
                    commit: at.clone(),
                },
                at: crate::vcs::CommitId::parse(&at).unwrap(),
                branch: crate::vcs::RawRefName::new("main"),
            },
        );
        let stopped = view(&dir).stopped.expect("set back");
        assert_eq!(stopped.kind, StoppedKind::Carry);
        assert_eq!(stopped.hold, Some(crate::vcs::Hold::SetBack));
        assert_eq!(stopped.moves_when_done.unwrap().as_str(), "main");
        std::fs::write(dir.join("a.txt"), "on\n").unwrap();
        git(&dir, &["commit", "-q", "-am", "moved on"]);
        assert_eq!(view(&dir).stopped, None, "moved since: ended outside");
    }

    #[test]
    fn a_carry_held_detached_at_its_tip_reads_as_stopped_with_its_hold() {
        use super::super::checkout_record::RecordBody;
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        let at = git(&dir, &["rev-parse", "HEAD"]);
        git(&dir, &["checkout", "-q", "--detach"]);
        record_set_back(
            &dir,
            RecordBody::Carry {
                branch: "main".into(),
                at,
                carries: Vec::new(),
            },
        );
        let stopped = view(&dir).stopped.expect("held");
        assert_eq!(stopped.kind, StoppedKind::Carry);
        assert_eq!(stopped.hold, Some(crate::vcs::Hold::SetBack));
    }
}
