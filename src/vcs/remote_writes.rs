//! Moving a branch at a remote, which answers for itself or not at all.

use super::{CommitId, RemoteHandle, VcsError};
use crate::plan::afterwards::AtRemote;
use crate::whose::change::StoreAt;
use crate::writer::effects::Numbered;

/// Shared by the threads of one that sends side by side.
pub trait RemoteWrites: Sync {
    /// Whether a branch of `remote` has `commit`, by the copies `store` keeps
    /// of what the remote last answered.
    fn has(
        &self,
        store: &StoreAt,
        remote: &RemoteHandle,
        commit: &CommitId,
    ) -> Result<bool, VcsError>;

    /// Ask the remote to have its branch as `it` says. Where that loses a commit
    /// there, only if the branch still stands as planned; without that the remote
    /// says no wherever it would lose one. The VCS brings the copy here along once
    /// the remote has answered, and nobody else does. An error is one of the VCS
    /// here, which then asked nobody.
    fn send(&self, by: &Numbered, it: &AtRemote) -> Result<(Answered, Said), VcsError>;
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

/// What came with an answer and isn't in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Said {
    /// What a hook here and the remote said. Of a no, only what the hook wrote on
    /// its stdout: the rest is why.
    pub words: String,
    /// The tags that went along by the person's settings.
    pub tags: Vec<String>,
}
