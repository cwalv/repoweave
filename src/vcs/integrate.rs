//! Taking other work into a checkout's branch (replaying it onto another
//! commit, merging another commit in, copying commits onto it) and
//! continuing the VCS's own operation where one stopped.

use super::{Brought, CheckoutView, CommitId, Conflict, DerivedContentPolicy, Effect, RecordKey};

/// What to take into the branch the checkout is on. Every kind moves that
/// branch only, and leaves what it rewrote in the record under its key.
#[derive(Debug, Clone)]
pub enum Integration {
    /// The commits of `from..` the branch's tip, replayed onto `onto`.
    Replay {
        onto: CommitId,
        from: CommitId,
        derived: DerivedContentPolicy,
        key: RecordKey,
    },
    /// `with` merged in, as one commit with `message`.
    Merge {
        with: CommitId,
        message: String,
        derived: DerivedContentPolicy,
        key: RecordKey,
    },
    /// Each of `commits`, in order, copied onto the branch; a merge commit
    /// against its parent number `mainline`, from 1.
    Copy {
        commits: Vec<CommitId>,
        mainline: Option<usize>,
        key: RecordKey,
    },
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
    },
}

impl Integrated {
    pub fn view(&self) -> &CheckoutView {
        match self {
            Self::Done { view, .. } | Self::Stopped { view, .. } => view,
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
