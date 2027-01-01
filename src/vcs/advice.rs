//! What an operator can do by hand, in VCS-general words, for a backend to
//! spell.

use super::StoppedKind;

/// One word of an action: a `<placeholder>` core fills from what it judged,
/// or one the operator fills.
pub type Arg = &'static str;

/// Several words of an action, each its own argument where it stands.
pub type Args = &'static [Arg];

/// An action an operator runs by hand in one checkout, `<checkout>` in its
/// spelling. No action drops a commit or an edit, or names a force, a reset
/// or the checkout's record of its moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    MarkResolved(Args),
    Remove(Args),
    ContinueStopped(StoppedKind),
    CancelStopped(StoppedKind),
    /// End a [`Search`](StoppedKind::Search) and stay on the commit it stands
    /// at, on no branch, where canceling it goes back to the branch it began
    /// on.
    LeaveSearch,
    ClearBusyMark,
    TurnOnRecording,
    /// Compare the files again that the VCS was told to treat as the mark
    /// says.
    CompareAgain {
        paths: Args,
        mark: Unseen,
    },
    CreateBranch {
        name: Arg,
        at: Arg,
    },
    SwitchTo(Arg),
    /// Stand on no branch: at `at`, else where the checkout stands.
    Detach {
        at: Option<Arg>,
    },
    /// Mark every untracked file for the next commit, so a commit of the
    /// edits takes it.
    TrackUntracked,
    /// Record every edit to a tracked file as a commit, with the message at
    /// `<message>`.
    CommitEdits,
    /// List what the checkout holds that its commit does not.
    ShowEdits,
    /// Remove the linked checkout at the path.
    RemoveCheckout(Arg),
    /// Publish `at` to `remote` as its branch `branch`.
    PushAs {
        remote: Arg,
        at: Arg,
        branch: Arg,
    },
    /// Make `remote` where branches publish to unless told otherwise.
    PublishTo(Arg),
    AddRemote {
        name: Arg,
        url: Arg,
    },
    /// Give the remote another url.
    RepointRemote {
        name: Arg,
        url: Arg,
    },
    /// Stop the branch taking in from the remote branch it names.
    StopTakingIn(Arg),
    /// Record who authors commits made here.
    SetIdentity,
    /// Record who authors commits made in the one checkout, and no other.
    SetCheckoutIdentity,
    /// Put the nested checkouts at the paths where the commit records them.
    FollowNested(Args),
    /// Check out the nested checkout at the path where there is none yet, and those
    /// nested in it, asking its remote for what isn't here.
    FillNested(Arg),
    /// Record as a commit, with the message at `<message>`, where the nested
    /// checkouts at the paths stand.
    RecordNested(Args),
    /// Record the files at the paths, as they stand, as a commit with the
    /// message at `<message>`, leaving every other edit where it is.
    CommitPaths(Args),
    /// The action, run in the nested checkout at the path.
    Within {
        nested: Arg,
        action: &'static Action,
    },
    /// The word an rwv command takes for the commit the checkout stands on.
    NameCurrentCommit,
    /// Release the store's lock on its record of the linked checkout at the
    /// path, run in the store.
    UnlockCheckout(Arg),
    /// Make the store's default branch, the one a clone of it checks out,
    /// the branch named, run in the store.
    PointDefaultBranch(Arg),
    /// Set aside the edits, leaving the checkout's files matching its
    /// commit, the files `including` names among them.
    SetAsideEdits(Including),
    /// Make the paths' next-commit version their commit's again, keeping
    /// the files.
    TakeOutOfNextCommit(Args),
    /// Make the paths, in the files and in the next commit, what the commit
    /// the checkout stands on holds, dropping their edits.
    PutBackCommitted(Args),
    /// Copy the commits at `ids` onto the branch the checkout stands on, each
    /// a merge taken against its first parent where `of_merges`; run in
    /// `into`, else in the checkout.
    CopyCommits {
        ids: Arg,
        of_merges: bool,
        into: Option<Arg>,
    },
    /// Add commits undoing the commits at the ids.
    UndoCommits(Arg),
    /// Merge the commit into the branch the checkout stands on, recording a
    /// merge even where the branch could move to it.
    MergeRecorded(Arg),
    /// Move the branch the checkout stands on forward to the commit, and refuse
    /// where that would leave a commit behind.
    MoveForward(Arg),
    /// Move the branch the checkout stands on to the commit, keeping the edits.
    MoveKeepingEdits(Arg),
    /// Delete the ignored files and directories.
    RemoveIgnored,
    /// Link the checkouts at the paths to their store again after it was moved,
    /// run where the store stands now.
    LinkAgain(Arg),
    /// Take in what the remote holds.
    TakeInFrom(Arg),
    /// Record the branch the remote names as its default, as the remote
    /// says.
    LearnRemoteDefault(Arg),
    /// Record `branch` as `remote`'s default branch.
    RecordRemoteDefault {
        remote: Arg,
        branch: Arg,
    },
    /// Publish `branch` to `remote` under its own name, and have it take in
    /// from there.
    PublishBranch {
        remote: Arg,
        branch: Arg,
    },
}

/// What [`Action::SetAsideEdits`] takes besides the edits to tracked files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Including {
    Nothing,
    Untracked,
    Ignored,
}

/// Why the VCS does not compare a tracked file with its working version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Unseen {
    /// Told to treat it as unchanged.
    AssumedUnchanged,
    /// Told to treat it as outside the checkout.
    OutsideCheckout,
}

/// How a backend spells an [`Action`]: one line the operator runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spelling(pub String);

impl std::fmt::Display for Spelling {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Action {
    /// The action in VCS-general words, for a backend with no spelling of it.
    pub fn said(self) -> &'static str {
        match self {
            Action::MarkResolved(_) => "mark the paths resolved",
            Action::Remove(_) => "remove the paths",
            Action::ContinueStopped(_) => "continue the stopped operation",
            Action::CancelStopped(_) => "cancel the stopped operation",
            Action::LeaveSearch => "end the search where it stands, on no branch",
            Action::ClearBusyMark => "clear the VCS's in-use mark",
            Action::TurnOnRecording => "turn on the checkout's record of its moves",
            Action::CompareAgain { .. } => "have the VCS compare the paths again",
            Action::CreateBranch { .. } => "create the branch at the commit",
            Action::SwitchTo(_) => "switch to the branch",
            Action::Detach { .. } => "stand on no branch",
            Action::TrackUntracked => "mark the untracked files for the next commit",
            Action::CommitEdits => "commit the edits",
            Action::ShowEdits => "list the checkout's edits",
            Action::RemoveCheckout(_) => "remove the linked checkout",
            Action::PushAs { .. } => "publish the commit to the remote as the branch",
            Action::PublishTo(_) => "make the remote where branches publish",
            Action::AddRemote { .. } => "add the remote",
            Action::RepointRemote { .. } => "give the remote the new url",
            Action::StopTakingIn(_) => "stop the branch taking in from its remote branch",
            Action::SetIdentity => "record who authors commits",
            Action::SetCheckoutIdentity => "record who authors commits made in the checkout",
            Action::FollowNested(_) => "put the nested checkouts where the commit records them",
            Action::FillNested(_) => "check out the nested checkout where the commit records it",
            Action::RecordNested(_) => "commit where the nested checkouts stand",
            Action::CommitPaths(_) => "commit the paths as they stand",
            Action::Within { action, .. } => action.said(),
            Action::NameCurrentCommit => "the id of the commit the checkout stands on",
            Action::UnlockCheckout(_) => "unlock the store's record of the linked checkout",
            Action::PointDefaultBranch(_) => "make the branch the store's default branch",
            Action::SetAsideEdits(Including::Nothing) => "set aside the edits",
            Action::SetAsideEdits(Including::Untracked) => {
                "set aside the edits, the untracked files among them"
            }
            Action::SetAsideEdits(Including::Ignored) => {
                "set aside the edits, the untracked and ignored files among them"
            }
            Action::TakeOutOfNextCommit(_) => {
                "make the paths' next-commit version their commit's again"
            }
            Action::PutBackCommitted(_) => {
                "make the paths what the checkout's commit holds, dropping their edits"
            }
            Action::CopyCommits { .. } => "copy the commits onto the branch",
            Action::UndoCommits(_) => "add commits undoing the commits",
            Action::MergeRecorded(_) => "merge the commit, recording a merge",
            Action::MoveForward(_) => "move the branch forward to the commit",
            Action::MoveKeepingEdits(_) => "move the branch to the commit, keeping the edits",
            Action::RemoveIgnored => "delete the ignored files",
            Action::LinkAgain(_) => "link the checkouts to their store again",
            Action::TakeInFrom(_) => "take in what the remote holds",
            Action::LearnRemoteDefault(_) => "record the remote's default branch as it names it",
            Action::RecordRemoteDefault { .. } => "record the branch as the remote's default",
            Action::PublishBranch { .. } => "publish the branch to the remote",
        }
    }
}

/// `action` as `vcs` spells it, else in VCS-general words.
pub fn spelled(vcs: &dyn super::Vcs, action: Action) -> String {
    vcs.advice(&action)
        .map_or_else(|| action.said().to_owned(), |spelling| spelling.0)
}

/// [`spelled`] with `<checkout>` filled with `dir`.
pub fn spelled_in(vcs: &dyn super::Vcs, action: Action, dir: &std::path::Path) -> String {
    spelled(vcs, action).replace("<checkout>", &crate::workspace::quoted(dir))
}

/// How the operator finishes a stop of `op` in `<checkout>`, the conflicted
/// paths at `<files>`: a replay ends at marking them resolved, since rwv's
/// own verb continues it.
pub fn resolving(vcs: &dyn super::Vcs, op: super::ConflictOp) -> String {
    let mut lines = vec![
        "  # edit conflicted files".to_owned(),
        format!("  {}", spelled(vcs, Action::MarkResolved(&["<files>"]))),
    ];
    if op != super::ConflictOp::Rebase {
        lines.push(format!(
            "  {}",
            spelled(vcs, Action::ContinueStopped(op.stopped()))
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_action_a_vcs_cannot_spell_is_said_in_general_words() {
        let fake = crate::vcs::testing::FakeVcs::new();
        assert_eq!(
            spelled(&fake, Action::ClearBusyMark),
            "clear the VCS's in-use mark"
        );
        assert_eq!(
            spelled(&fake, Action::MarkResolved(&["<paths>"])),
            "mark the paths resolved"
        );
    }

    #[test]
    fn git_spells_each_action_in_the_checkout_and_says_what_it_cannot() {
        let git = crate::git::git_vcs();
        assert_eq!(
            spelled(git.as_ref(), Action::MarkResolved(&["<paths>"])),
            "git -C <checkout> add -- <paths>"
        );
        assert_eq!(
            spelled(git.as_ref(), Action::CancelStopped(StoppedKind::Search)),
            "git -C <checkout> bisect reset"
        );
        assert_eq!(
            spelled(git.as_ref(), Action::LeaveSearch),
            "git -C <checkout> bisect reset HEAD"
        );
        assert_eq!(
            spelled(git.as_ref(), Action::ContinueStopped(StoppedKind::Replay)),
            "git -C <checkout> rebase --continue"
        );
        assert_eq!(
            spelled(git.as_ref(), Action::ContinueStopped(StoppedKind::Carry)),
            "continue the stopped operation",
            "a carry is rwv's own stop: no git command continues it"
        );
        assert_eq!(
            spelled(
                git.as_ref(),
                Action::CreateBranch {
                    name: "my branch",
                    at: "<sha>"
                }
            ),
            "git -C <checkout> branch \"my branch\" <sha>"
        );
    }
}
