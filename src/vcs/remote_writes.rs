//! Moving a branch at a remote, which answers for itself or not at all.

use super::{CommitId, RemoteHandle, VcsError};
use crate::whose::change::{RemoteBranchAt, StoreAt};
use crate::writer::effects::Numbered;

pub trait RemoteWrites {
    /// Whether a branch of `remote` has `commit`, by the copies `store` keeps
    /// of what the remote last answered.
    fn has(
        &self,
        store: &StoreAt,
        remote: &RemoteHandle,
        commit: &CommitId,
    ) -> Result<bool, VcsError>;

    /// Ask the remote to have its branch `at` on `to`, or to delete it, where
    /// `only_from` is given only if it stands there. Without it the remote says
    /// no wherever it would lose a commit by it. The VCS brings the copy here
    /// along once the remote has answered, and nobody else does. An error is
    /// one of the VCS here, which then asked nobody.
    fn send(
        &self,
        by: &Numbered,
        at: &RemoteBranchAt,
        to: Option<&CommitId>,
        only_from: Option<&CommitId>,
    ) -> Result<Answered, VcsError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answered {
    Yes,
    /// The remote said no, or the VCS or a hook here before anything was sent.
    No(String),
    /// The VCS ended without an answer of the remote, which may have done it
    /// all the same.
    Nothing(String),
}
