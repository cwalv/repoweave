//! Taking other work into a checkout's branch (replaying it onto another
//! commit, merging another commit in, copying commits onto it) and
//! continuing the VCS's own operation where one stopped.

use super::{
    Annotation, Brought, CheckoutView, CommitId, Conflict, DerivedContentPolicy, Effect, RecordKey,
};

/// How one side of two comes to hold what the other brings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Joining {
    /// The two are merged from what they both come of.
    Merge,
    /// The branch moves to the other side, or its own commits onto it.
    Move,
    /// The other side alone is copied onto the branch, its change taken
    /// against its parent number `mainline`, or its first.
    Copy { mainline: Option<usize> },
}

/// What to take into the branch the checkout is on, or, on a detached
/// checkout, into HEAD. Every kind moves that one pointer only, and leaves
/// what it rewrote in the record under its key.
#[derive(Debug, Clone)]
pub enum Integration {
    /// The commits of `from..` the tip, replayed onto `onto`.
    Replay {
        onto: CommitId,
        from: CommitId,
        derived: DerivedContentPolicy,
        key: RecordKey,
    },
    /// `with` merged in as one new commit with `message` and `notes`, in
    /// the parent order `order` names. It never fast-forwards, in either
    /// order: a branch behind `with` is advanced by a bring before it. A
    /// `with` the tip already holds is still merged under `IncomingFirst`,
    /// whose first parent it becomes; under `HeadFirst` there is nothing to
    /// merge, and the integration is done with the tip as it stood and
    /// nothing written.
    Merge {
        with: CommitId,
        order: MergeOrder,
        message: String,
        notes: Vec<Annotation>,
        derived: DerivedContentPolicy,
        conclude: Conclude,
        key: RecordKey,
    },
    /// Each of `commits`, in order, copied onto the tip; a merge commit
    /// against its parent number `mainline`, from 1.
    Copy {
        commits: Vec<CommitId>,
        mainline: Option<usize>,
        conclude: Conclude,
        key: RecordKey,
    },
}

/// Which parent of a merge comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MergeOrder {
    /// The checkout's tip first, `with` second.
    HeadFirst,
    /// `with` first, the checkout's tip second.
    IncomingFirst,
}

/// Who makes the commit that ends a merge or a copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Conclude {
    /// The VCS's own operation commits it.
    ByVcs,
    /// The result is left in the files and the next-commit record,
    /// [`Integrated::Composed`]; core writes what it composes into it and
    /// concludes it with `commit(.., CommitWhat::Composed, .., key)`.
    ByCore,
}

impl Integration {
    pub fn key(&self) -> &RecordKey {
        match self {
            Self::Replay { key, .. } | Self::Merge { key, .. } | Self::Copy { key, .. } => key,
        }
    }
}

/// A result holding a conflict anywhere is `Stopped`.
#[derive(Debug, Clone)]
pub enum Integrated {
    Done {
        view: CheckoutView,
        effect: Effect,
    },
    Stopped {
        view: CheckoutView,
        effect: Effect,
        conflicts: Vec<Conflict>,
        /// What the VCS wrote as it stopped, verbatim: a merge driver's or a
        /// hook's error beside its own account of the stop.
        vcs_said: String,
    },
    /// A [`Conclude::ByCore`] integration that applied clean: nothing is
    /// committed yet.
    Composed {
        view: CheckoutView,
        effect: Effect,
    },
}

impl Integrated {
    pub fn view(&self) -> &CheckoutView {
        match self {
            Self::Done { view, .. } | Self::Stopped { view, .. } | Self::Composed { view, .. } => {
                view
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum Resumed {
    Integration(Integrated),
    Carry(Brought),
}

/// Which commit each commit an integration took in became; `None` for one
/// it dropped. `complete` is `false` wherever the backend cannot account
/// for every commit the branch holds beyond where the integration began:
/// core then never reads a missing entry as "nothing rewritten".
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Rewrites {
    pub map: Vec<(CommitId, Option<CommitId>)>,
    /// Every commit the integration wrote, oldest first, images and the
    /// commits no commit became alike.
    pub written: Vec<CommitId>,
    /// Commits the integration wrote that a later rewrite of its result
    /// replaced, so `written` no longer names them.
    pub superseded: Vec<CommitId>,
    pub complete: bool,
}

/// The VCS's own operation an integration left stopped, as its record
/// holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VcsStop {
    pub kind: super::StoppedKind,
    /// Left by `recover` after a kill inside one of the VCS's steps: what
    /// stands may be a step's partial write.
    pub cut_short: bool,
}

/// A commit to write with no checkout: what its tree, message and authorship
/// are made from.
#[derive(Debug, Clone)]
pub struct NewCommit<'a> {
    pub tree: TreeFrom<'a>,
    pub parents: Vec<CommitId>,
    pub message: MessageFrom<'a>,
    pub authorship: Authorship,
}

#[derive(Debug, Clone)]
pub enum TreeFrom<'a> {
    Tree(super::TreeId),
    /// The tree of `of`, with each path in `changes` replaced or removed.
    Changed {
        of: CommitId,
        changes: &'a [super::FileChange],
    },
}

#[derive(Debug, Clone)]
pub enum MessageFrom<'a> {
    New(String),
    /// The message of `of`, its annotations under `key` replaced by `notes`.
    Like {
        of: CommitId,
        key: &'a str,
        notes: &'a [Annotation],
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Authorship {
    Now,
    /// The author and date of this commit.
    Of(CommitId),
}

/// A merge of two commits read from their objects alone, written into no
/// checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merged {
    pub tree: super::TreeId,
    /// The paths left conflicted; empty for a clean merge.
    pub conflicts: Vec<String>,
    /// The files placed by a rename that met more than a change, the first
    /// commit's side being here.
    pub renamed: Vec<super::Renamed>,
    /// What the VCS wrote as it merged, beside its own record of the merge,
    /// verbatim. Empty where it wrote nothing.
    pub vcs_said: String,
}
