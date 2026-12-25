//! A linked checkout from before git registers it until it is whole. Its
//! registration is locked meanwhile, and the lock's reason says so in rwv's own
//! words: git keeps such a registration, and `git worktree list` shows it.

use super::checkout::{self, fill_around};
use super::engine::Session;
use super::present::head::{self, RefMove, HEADS};
use super::present::{index, stops};
use super::{gix_at, oid, OrFailed};
use crate::liveness;
use crate::path_spelling::printed_path;
use crate::vcs::{
    Busy, BusyBy, CommitId, Holder, Interrupted, LinkedWrite, On, Operation, RawRefName, RecordKey,
    VcsError, Why,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const SAYS: &str = "rwv is making this checkout: ";

/// The text alone says that a checkout is not finished, never the lock: one kept
/// locked for longer says something else in its reason.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Making {
    at: CommitId,
    branch: Option<RawRefName>,
    pub(super) step: Option<RecordKey>,
    /// The process at it, as a lock file names one; none once it gave up.
    by: Option<String>,
}

fn sign(private: &Path) -> PathBuf {
    private.join("locked")
}

impl Making {
    pub(super) fn new(
        at: &CommitId,
        branch: Option<&RawRefName>,
        step: Option<&RecordKey>,
    ) -> Self {
        Self {
            at: at.clone(),
            branch: branch.cloned(),
            step: step.cloned(),
            by: Some(liveness::holder_body()),
        }
    }

    pub(super) fn reason(&self) -> String {
        let all = serde_json::to_string(self).expect("a making serializes");
        format!("{SAYS}{all}")
    }

    /// What the registration in `private` says of a making, in whole or not at
    /// all: any other reason is somebody else's.
    pub(super) fn of(private: &Path) -> Option<Self> {
        let said = std::fs::read_to_string(sign(private)).ok()?;
        serde_json::from_str(said.trim_end().strip_prefix(SAYS)?).ok()
    }

    /// Each checkout of the store at `common_dir` that says it is being made,
    /// with its registration.
    pub(super) fn all(common_dir: &Path) -> Vec<(PathBuf, PathBuf, Self)> {
        let registered = std::fs::read_dir(common_dir.join("worktrees"));
        let each = registered.into_iter().flatten().flatten();
        each.filter_map(|entry| {
            let private = entry.path();
            let making = Self::of(&private)?;
            let dir = std::fs::read_to_string(private.join("gitdir")).ok()?;
            let dir = private
                .join(printed_path(dir.trim()))
                .parent()?
                .to_path_buf();
            Some((dir, private, making))
        })
        .collect()
    }

    fn running(&self) -> Option<Holder> {
        let by = self
            .by
            .as_deref()
            .filter(|by| !liveness::holder_is_gone(by))?;
        let liveness::Who { pid, host } = liveness::who(by)?;
        let reachable = liveness::names_this_host(by);
        Some(Holder {
            pid,
            host,
            reachable,
        })
    }

    pub(super) fn runs(&self) -> bool {
        self.running().is_some()
    }

    pub(super) fn end(private: &Path) -> Result<(), VcsError> {
        std::fs::remove_file(sign(private)).or_failed("unlock a finished checkout")
    }

    fn give_up(mut self, private: &Path) -> Result<(), VcsError> {
        self.by = None;
        crate::durable_file::replace(&sign(private), self.reason().as_bytes())
            .or_failed("say that a checkout is not finished")
    }

    /// Whether all but the sign is done, wherever HEAD was moved to since. The
    /// files and the index are written before HEAD goes to the branch, which its
    /// log says. One made on no branch does not show it: there an index without
    /// some of the commit's files counts as unfinished.
    fn is_whole(&self, dir: &Path) -> Result<bool, VcsError> {
        let git = gix_at(dir)?;
        if index::never_written(&git) {
            return Ok(false);
        }
        if let Some(branch) = &self.branch {
            let on = head::symbolic(&head::head_text(git.git_dir())?);
            let went = head::switched_to(git.git_dir()).unwrap_or_default();
            return Ok(on.as_ref() == Some(branch) || went.contains(&branch.to_string()));
        }
        let commit = git.find_commit(oid(&self.at)).or_failed("read a commit")?;
        let tree = commit.tree_id().or_failed("read a commit")?.detach();
        let staged = index::paths(&index::open(&git)?);
        let mut files = index::entries_of_tree(&git, tree)?.into_keys();
        Ok(files.all(|path| staged.contains(&path)))
    }

    /// Whether HEAD is where git registered it, and never was elsewhere. With no
    /// log to tell, an index says that somebody or rwv went on from there.
    pub(super) fn is_as_registered(&self, dir: &Path) -> Result<bool, VcsError> {
        let git = gix_at(dir)?;
        let at = On::Detached {
            at: self.at.clone(),
        };
        let own = self.branch.as_ref().map(ToString::to_string);
        let stayed = match head::switched_to(git.git_dir()) {
            Some(to) => to.iter().all(|to| Some(to) == own.as_ref()),
            None => index::never_written(&git),
        };
        Ok(stayed
            && head::on(&git)? == at
            && !head::was_elsewhere(git.git_dir(), &self.at)
            && stops::kind(git.git_dir()).is_none())
    }
}

/// Whether nobody did anything in the checkout at `dir` since `making` of it was
/// cut short.
pub(super) fn is_untouched(making: &Making, dir: &Path) -> Result<bool, VcsError> {
    Ok(put_in(dir)?.is_empty() && making.is_as_registered(dir)?)
}

/// Leave nothing of a `making` that failed, but where somebody used it, or what
/// it wrote was not put back: there the sign stays.
pub(super) fn failed(making: Making, dir: &Path, private: &Path) {
    let ended = match making.is_whole(dir) {
        Ok(true) => Making::end(private).is_ok(),
        _ => {
            is_untouched(&making, dir).unwrap_or(false)
                && crate::trash::move_out_and_delete(dir).is_ok()
                && std::fs::remove_dir_all(private).is_ok()
        }
    };
    if !ended && private.exists() {
        let _ = making.give_up(private);
    }
}

/// The making that a kill or a failure left unfinished in `private`, which is of
/// the checkout at `dir`.
pub(super) fn cut_short(dir: &Path, private: &Path) -> Option<Making> {
    let making = Making::of(private).filter(|making| !making.runs())?;
    (!making.is_whole(dir).unwrap_or(false)).then_some(making)
}

/// Each making in the store at `common_dir` that runs, or was cut short. One of
/// an operation that lacks but the sign is among them: that operation is to know
/// of it.
pub(super) fn unfinished(common_dir: &Path) -> Vec<LinkedWrite> {
    let mut found = Vec::new();
    for (dir, private, making) in Making::all(common_dir) {
        let operation = Operation::CreateCheckout;
        let since = sign(&private).metadata().and_then(|m| m.modified()).ok();
        let busy = making.running().map(|holder| Busy {
            by: BusyBy::Rwv { operation, holder },
            since,
            mark: None,
        });
        if busy.is_none() && making.step.is_none() && cut_short(&dir, &private).is_none() {
            continue;
        }
        let interrupted = busy.is_none().then_some(Interrupted {
            operation,
            key: making.step,
            since,
            progress: None,
            failed: None,
            restoring: None,
            put_back: false,
        });
        found.push(LinkedWrite {
            dir,
            interrupted,
            busy,
        });
    }
    found
}

/// Take the sign off each checkout a kill left with nothing else to do.
pub(super) fn end_whole(common_dir: &Path) -> Result<(), VcsError> {
    for (dir, private, making) in Making::all(common_dir) {
        if making.step.is_none() && !making.runs() && making.is_whole(&dir).unwrap_or(false) {
            Making::end(&private)?;
        }
    }
    Ok(())
}

/// What stands in the checkout at `dir`, whose making was cut short before its
/// files were written, or put back: none of it is rwv's.
pub(super) fn put_in(dir: &Path) -> Result<Vec<String>, VcsError> {
    fn below(top: &Path, dir: &Path, found: &mut Vec<String>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let at = entry.path();
            let path = at.strip_prefix(top).expect("it is below");
            if [".git", ".jj"].iter().any(|own| path == Path::new(own)) {
                continue;
            }
            match entry.file_type()?.is_dir() {
                true => below(top, &at, found)?,
                false => found.push(path.to_string_lossy().into_owned()),
            }
        }
        Ok(())
    }
    let mut found = Vec::new();
    below(dir, dir, &mut found).or_failed("look at what a checkout holds")?;
    found.extend(index::paths(&index::open(&gix_at(dir)?)?));
    found.sort();
    found.dedup();
    Ok(found)
}

/// Finish `making` of the checkout at `dir`, registered in `private`: what
/// stands there stays, and what is missing of `held`, or of the commit, is
/// written beside it. Refused where the checkout was moved since.
pub(super) fn finish(
    dir: &Path,
    private: &Path,
    making: &Making,
    held: Option<&CommitId>,
) -> Result<(), VcsError> {
    let moved = || VcsError::refused(dir, Why::Moved);
    if making.is_whole(dir)? {
        let git = gix_at(dir)?;
        let stands = head::on(&git)?.commit() == Some(&making.at)
            && !head::was_elsewhere(git.git_dir(), &making.at);
        return match stands {
            true => Making::end(private),
            false => Err(moved()),
        };
    }
    if !making.is_as_registered(dir)? {
        return Err(moved());
    }
    checkout::open(dir)?;
    fill_around(dir, &making.at, held)?;
    if let Some(name) = &making.branch {
        let tip = head::tip(&gix_at(dir)?, &format!("{HEADS}{name}"))?;
        let at = Some(making.at.clone());
        let moves = match &tip {
            None => vec![RefMove::branch(name, None, at.as_ref())],
            Some(_) if tip == at => Vec::new(),
            Some(_) => return Err(moved()),
        };
        let name = name.clone();
        Session::stand(dir, &On::Branch { name, tip: at }, moves)?;
    }
    Making::end(private)
}
