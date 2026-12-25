//! HEAD attached to a branch, refs moved by compare-and-swap, and the reflog
//! entries git users and `@{-1}` read. `jj_lib::git::export_refs` detaches the
//! HEAD of every worktree standing on a branch it moves, so branches are moved
//! here and jj is told they already moved.

use crate::git::shared::{brought_to_by, logged_newest_first};
use crate::jj::hold::Hold;
use crate::jj::{commit_id, failed, gix_at, oid, pending, OrFailed};
use crate::vcs::{CommitId, On, RawRefName, VcsError, Why};
use gix::lock::acquire::Fail;
use gix::refs::transaction::{Change, LogChange, PreviousValue, RefEdit, RefLog};
use gix::refs::{FullName, Target};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(in crate::jj) const HEADS: &str = "refs/heads/";

/// One ref moved from where it was read: `from` `None` where it must not
/// exist, `to` `None` where it goes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(in crate::jj) struct RefMove {
    pub(in crate::jj) name: String,
    pub(in crate::jj) from: Option<CommitId>,
    pub(in crate::jj) to: Option<CommitId>,
}

impl RefMove {
    pub(in crate::jj) fn branch(
        name: &RawRefName,
        from: Option<&CommitId>,
        to: Option<&CommitId>,
    ) -> Self {
        Self {
            name: format!("{HEADS}{name}"),
            from: from.cloned(),
            to: to.cloned(),
        }
    }
}

fn full_name(name: &str) -> Result<FullName, VcsError> {
    FullName::try_from(name).map_err(|e| failed(format!("read the ref name {name}"), e))
}

fn edit(m: &RefMove, message: &str) -> Result<RefEdit, VcsError> {
    let expected = match &m.from {
        Some(from) => PreviousValue::MustExistAndMatch(Target::Object(oid(from))),
        None => PreviousValue::MustNotExist,
    };
    Ok(RefEdit {
        change: match &m.to {
            Some(to) => Change::Update {
                log: LogChange {
                    mode: RefLog::AndReference,
                    force_create_reflog: false,
                    message: message.into(),
                },
                expected,
                new: Target::Object(oid(to)),
            },
            None => Change::Delete {
                expected,
                log: RefLog::AndReference,
            },
        },
        name: full_name(&m.name)?,
        deref: false,
    })
}

/// Move `moves`, each from where it was read. The log of a HEAD on one of them
/// is the caller's to write.
pub(in crate::jj) fn move_refs(
    hold: &Hold,
    moves: &[RefMove],
    message: &str,
) -> Result<(), VcsError> {
    let common_dir = hold.common_dir();
    let repo = with_committer(gix_at(common_dir)?);
    let edits = moves
        .iter()
        .filter(|m| m.from != m.to)
        .map(|m| edit(m, message))
        .collect::<Result<Vec<_>, _>>()?;
    if edits.is_empty() {
        return Ok(());
    }
    let mut locks: Vec<PathBuf> = edits
        .iter()
        .map(|e| common_dir.join(format!("{}.lock", e.name.as_bstr())))
        .collect();
    if moves.iter().any(|m| m.to.is_none()) {
        locks.push(common_dir.join("packed-refs.lock"));
    }
    let waits = |ms| Fail::AfterDurationWithBackoff(Duration::from_millis(ms));
    let refused = |e: anyhow::Error| {
        let moved = moves
            .iter()
            .any(|m| tip(&repo, &m.name).ok().flatten() != m.from);
        match moved {
            true => VcsError::refused(common_dir, Why::Moved),
            false => failed("move a ref", e),
        }
    };
    let prepared = repo
        .refs
        .transaction()
        .prepare(edits, waits(100), waits(1000))
        .map_err(|e| refused(e.into()))?;
    hold.name(&locks)?;
    let who = repo.committer().transpose().or_failed("move a ref")?;
    prepared
        .commit(who)
        .map(drop)
        .map_err(|e| refused(e.into()))
}

/// gix then writes to no log at all, where git still adds to one that exists.
fn makes_no_log(repo: &gix::Repository) -> bool {
    repo.config_snapshot().boolean("core.logAllRefUpdates") == Some(false)
}

/// Move refs that no checkout stands on and jj knows nothing of.
pub(in crate::jj) fn move_refs_marked(
    dir: &Path,
    moves: &[RefMove],
    message: &str,
) -> Result<(), VcsError> {
    if moves.iter().all(|m| m.from == m.to) {
        return Ok(());
    }
    let hold = pending::enter(&gix_at(dir)?)?;
    pending::write_refs(&hold, moves, message).map_err(Into::into)
}

fn with_committer(mut repo: gix::Repository) -> gix::Repository {
    let _ = repo.committer_or_set_generic_fallback();
    repo
}

/// The commit `name` names, through a tag.
pub(in crate::jj) fn tip(repo: &gix::Repository, name: &str) -> Result<Option<CommitId>, VcsError> {
    let Some(mut found) = repo.try_find_reference(name).or_failed("read a ref")? else {
        return Ok(None);
    };
    Ok(found
        .peel_to_id()
        .ok()
        .and_then(|id| CommitId::parse(&id.to_hex().to_string()).ok()))
}

pub(in crate::jj) fn refuse_reftable(repo: &gix::Repository, dir: &Path) -> Result<(), VcsError> {
    let stores_refs_as_reftable = repo
        .config_snapshot()
        .string("extensions.refStorage")
        .is_some_and(|format| format.as_slice() == b"reftable");
    match stores_refs_as_reftable {
        true => Err(VcsError::unreadable(
            dir.to_path_buf(),
            "this repository keeps its refs in the reftable format, which the jj engine cannot read; the git engine handles it"
                .to_owned(),
        )),
        false => Ok(()),
    }
}

pub(in crate::jj) fn head_text(git_dir: &Path) -> Result<String, VcsError> {
    let head = git_dir.join("HEAD");
    std::fs::read_to_string(&head)
        .map(|text| text.trim().to_owned())
        .map_err(|e| VcsError::io(format!("failed to read {}", head.display()), e))
}

pub(in crate::jj) fn symbolic(head: &str) -> Option<RawRefName> {
    head.strip_prefix("ref:")?
        .trim()
        .strip_prefix(HEADS)
        .map(RawRefName::new)
}

pub(in crate::jj) fn on(repo: &gix::Repository) -> Result<On, VcsError> {
    let text = head_text(repo.git_dir())?;
    if let Some(name) = symbolic(&text) {
        let tip = tip(repo, &format!("{HEADS}{name}"))?;
        return Ok(On::Branch { name, tip });
    }
    let at = repo.head_id().or_failed("read HEAD")?;
    Ok(On::Detached {
        at: commit_id(at.detach()),
    })
}

/// Point HEAD at `to` without moving a branch, with the log entry git's own
/// checkout writes.
pub(in crate::jj) fn attach(
    repo: &gix::Repository,
    was: &On,
    to: &On,
    message: Option<&str>,
) -> Result<(), VcsError> {
    if was.branch() == to.branch() && was.commit() == to.commit() && message.is_none() {
        return Ok(());
    }
    let spelled = |on: &On| match on {
        On::Branch { name, .. } => name.to_string(),
        On::Detached { at } => at.to_string(),
    };
    let text = match to {
        On::Branch { name, .. } => format!("ref: {HEADS}{name}\n"),
        On::Detached { at } => format!("{at}\n"),
    };
    write_head(repo, text.as_bytes())?;
    let message = message.map_or_else(
        || format!("checkout: moving from {} to {}", spelled(was), spelled(to)),
        str::to_owned,
    );
    log_head(repo, was.commit(), to.commit(), &message)
}

pub(in crate::jj) fn write_head(repo: &gix::Repository, text: &[u8]) -> Result<(), VcsError> {
    let head = repo.git_dir().join("HEAD");
    let hold = pending::enter(repo)?;
    let Some(_lock) = hold.lock(&head)? else {
        return Err(failed("write HEAD", "another git command holds HEAD.lock"));
    };
    crate::durable_file::replace(&head, text).or_failed("write HEAD")
}

/// Append an entry to HEAD's own log, which is not made where logging is off.
pub(in crate::jj) fn log_head(
    repo: &gix::Repository,
    from: Option<&CommitId>,
    to: Option<&CommitId>,
    message: &str,
) -> Result<(), VcsError> {
    match makes_no_log(repo) && !head_log(repo.git_dir()).exists() {
        true => Ok(()),
        false => record_head(repo, from, to, message),
    }
}

fn head_log(git_dir: &Path) -> PathBuf {
    git_dir.join("logs").join("HEAD")
}

/// [`log_head`], its log made whatever the setting says.
pub(in crate::jj) fn record_head(
    repo: &gix::Repository,
    from: Option<&CommitId>,
    to: Option<&CommitId>,
    message: &str,
) -> Result<(), VcsError> {
    let null = gix::ObjectId::null(repo.object_hash()).to_hex().to_string();
    let spelled = |id: Option<&CommitId>| id.map_or(null.clone(), |id| id.to_string());
    let who = super::config::signature(repo);
    let line = format!(
        "{} {} {} <{}> {}\t{message}\n",
        spelled(from),
        spelled(to),
        who.name,
        who.email,
        who.raw_time(),
    );
    let log = head_log(repo.git_dir());
    std::fs::create_dir_all(log.parent().expect("logs/HEAD has a parent"))
        .or_failed("make the logs directory")?;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .and_then(|mut f| f.write_all(line.as_bytes()))
        .or_failed("log HEAD's move")
}

fn log_lines(git_dir: &Path) -> Vec<String> {
    std::fs::read_to_string(head_log(git_dir))
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// The commit the checkout's files were last brought to, by HEAD's log: every
/// move made in the checkout appends to it and a move of its branch made
/// elsewhere does not.
pub(in crate::jj) fn last_brought_to(git_dir: &Path) -> Option<CommitId> {
    let attached = head_text(git_dir).is_ok_and(|head| symbolic(&head).is_some());
    brought_to_by(logged_newest_first(&head_log(git_dir)), attached)
}

/// Whether HEAD's log names another commit than `at`.
pub(in crate::jj) fn was_elsewhere(git_dir: &Path, at: &CommitId) -> bool {
    let named = |line: &String| line.split(' ').nth(1) == Some(at.as_str());
    !log_lines(git_dir).iter().all(named)
}

/// Each branch or commit HEAD was switched to, by its log; none where it has no
/// log.
pub(in crate::jj) fn switched_to(git_dir: &Path) -> Option<Vec<String>> {
    let log = std::fs::read_to_string(head_log(git_dir)).ok()?;
    let to = |line: &str| {
        let (_, moving) = line.split_once("\tcheckout: moving from ")?;
        Some(moving.split_once(" to ")?.1.to_owned())
    };
    Some(log.lines().filter_map(to).collect())
}

/// What HEAD's log says of its last move other than by a commit.
pub(in crate::jj) fn last_move(git_dir: &Path) -> Option<String> {
    log_lines(git_dir)
        .iter()
        .rev()
        .filter_map(|line| Some(line.split_once('\t')?.1.to_owned()))
        .find(|message| !message.starts_with("commit"))
}

/// The branch the checkout last switched away from, as `@{-1}` reads it.
pub(in crate::jj) fn left(git_dir: &Path) -> Option<RawRefName> {
    log_lines(git_dir)
        .iter()
        .rev()
        .find_map(|line| {
            let (from, _) = line
                .split_once('\t')?
                .1
                .strip_prefix("checkout: moving from ")?
                .split_once(" to ")?;
            Some(from.to_owned())
        })
        .filter(|from| CommitId::parse(from).is_err())
        .map(RawRefName::new)
}

/// The command that makes a branch, named as nothing in the store at `store`
/// is, at `tip`.
pub(in crate::jj) fn branch_command(
    repo: &gix::Repository,
    store: &Path,
    at: &CommitId,
) -> Result<String, VcsError> {
    let mut name = format!("kept-{}", at.short());
    for n in 2.. {
        if tip(repo, &format!("{HEADS}{name}"))?.is_none() {
            break;
        }
        name = format!("kept-{}-{n}", at.short());
    }
    Ok(format!(
        "git -C {} branch {name} {}",
        store.display(),
        at.as_str()
    ))
}
