//! One branch at a remote moved by one `git push`.

use super::records::{pushed_ref, PushedRef};
use super::store_view::split_remote;
use super::untouched::refs;
use super::{git_command, GitVcs, LOCAL_BRANCH_NAMESPACE};
use crate::vcs::{Answered, CommitId, RemoteHandle, RemoteWrites, VcsError};
use crate::whose::change::{RemoteBranchAt, StoreAt};
use crate::writer::effects::Numbered;

pub fn remote_writes() -> &'static dyn RemoteWrites {
    &GitVcs
}

/// Whether `words`, what was said to a send that was to move a branch only from
/// one commit, say that the remote has it at another, or has none.
pub fn has_it_elsewhere(words: &str) -> bool {
    words.contains("(stale info)")
}

impl RemoteWrites for GitVcs {
    fn has(
        &self,
        store: &StoreAt,
        remote: &RemoteHandle,
        commit: &CommitId,
    ) -> Result<bool, VcsError> {
        let store = &store.0;
        let remotes = Self::run(["remote"], store)?;
        let remotes: Vec<String> = remotes.lines().map(str::to_owned).collect();
        let copies = refs::names_with(store, "refs/remotes/", commit)?;
        let mut of = copies
            .iter()
            .filter_map(|copy| split_remote(copy, &remotes));
        Ok(of.any(|(of, _)| of == remote.name()))
    }

    /// Exit status 1 is git's own for refs that weren't pushed, where a line
    /// says of each what the remote answered, and where a hook here said no
    /// there is none. A connection that broke ends it with another.
    fn send(
        &self,
        _: &Numbered,
        at: &RemoteBranchAt,
        to: Option<&CommitId>,
        only_from: Option<&CommitId>,
    ) -> Result<Answered, VcsError> {
        let branch = format!("{LOCAL_BRANCH_NAMESPACE}{}", at.branch);
        let lease = only_from.map(|from| format!("--force-with-lease={branch}:{from}"));
        let refspec = format!("{}:{branch}", to.map_or("", CommitId::as_str));
        let mut args = vec!["push", "--porcelain"];
        args.extend(lease.as_deref());
        args.extend(["--", at.remote.name(), &refspec]);
        let out = git_command()
            .args(args.clone())
            .current_dir(refs::where_a_person_types(&at.store.0)?)
            .output()
            .map_err(|e| VcsError::io(format!("failed to run git {args:?}"), e))?;
        if out.status.success() {
            return Ok(Answered::Yes);
        }
        let told = String::from_utf8_lossy(&out.stdout);
        let said_no: Vec<_> = told.lines().filter(|line| line.starts_with('!')).collect();
        let summaries = said_no.iter().filter_map(|line| line.rsplit('\t').next());
        let mut words = summaries.collect::<Vec<_>>().join("\n");
        words += "\n";
        words += &String::from_utf8_lossy(&out.stderr);
        let words = words.trim().to_owned();
        let unanswered = |line: &&str| pushed_ref(line, &branch) == Some(PushedRef::Failed);
        Ok(match out.status.code() {
            Some(1) if !said_no.iter().any(unanswered) => Answered::No(words),
            _ => Answered::Nothing(words),
        })
    }
}
