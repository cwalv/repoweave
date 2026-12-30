//! What a verb is about to do, thing by thing, and what the person who typed
//! it said may go.

use crate::address;
use crate::manifest::RepoPath;
use crate::tree_path::TreePath;
use crate::vcs::{BackupName, CommitId, RawRefName, RemoteHandle, RestorePointMark};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;

/// The folder a checkout stands in, as it's named: where that leads is
/// [`Leads`](super::facts::Leads) to say.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CheckoutAt(pub PathBuf);

/// The folder a repository keeps its commits and refs in, shared by every
/// checkout linked to it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StoreAt(pub PathBuf);

/// The root of a weave or of a workweave.
#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RootAt(pub PathBuf);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PathAt {
    pub checkout: CheckoutAt,
    pub path: TreePath,
}

/// A part of a file that rwv writes while a person edits the rest.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Region {
    Managed(String),
    /// One member's entry in the lock.
    Pin(RepoPath),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RegionAt {
    pub file: PathAt,
    pub region: Region,
}

/// What stands at a root under one name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntryAt {
    pub root: RootAt,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BranchAt {
    pub store: StoreAt,
    pub branch: RawRefName,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RefAt {
    Branch(BranchAt),
    /// The HEAD of a checkout that is on no branch. One that is on a branch has
    /// none.
    Head {
        store: StoreAt,
        checkout: CheckoutAt,
    },
    Tag {
        store: StoreAt,
        tag: RawRefName,
    },
    RemoteCopy(RemoteBranchAt),
    RestorePoint {
        store: StoreAt,
        name: BackupName,
        mark: Option<RestorePointMark>,
    },
    Other {
        store: StoreAt,
        spelled: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RemoteBranchAt {
    pub store: StoreAt,
    pub remote: RemoteHandle,
    pub branch: RawRefName,
}

/// A branch at a remote together with the commit it was seen at, so that a
/// word given for one commit doesn't cover the next one pushed there.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RemoteTipAt {
    pub branch: RemoteBranchAt,
    pub tip: CommitId,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RecordAt {
    /// What a store keeps about a checkout linked to it.
    Checkout(CheckoutAt),
    /// How rwv uses a branch.
    Branch {
        project: CheckoutAt,
        name: RawRefName,
    },
    /// A file only rwv reads and writes.
    Note(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConfigAt {
    pub store: StoreAt,
    pub key: String,
}

/// One line of the paths a store has git ignore in all its checkouts.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LineAt {
    pub store: StoreAt,
    pub line: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Thing {
    Path(PathAt),
    Region(RegionAt),
    Entry(EntryAt),
    Checkout(CheckoutAt),
    Store(StoreAt),
    /// A repository inside a checkout: a submodule, or a clone somebody made.
    Inside(CheckoutAt),
    Ref(RefAt),
    RemoteBranch(RemoteBranchAt),
    Record(RecordAt),
    Config(ConfigAt),
    Line(LineAt),
}

/// A thing with what is about to be done to it. A verb hands over a line for
/// everything it can leave alone by itself, and [`judge`](super::judge) says
/// so where one is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Path(PathAt, PathDeed),
    Region(RegionAt, RegionDeed),
    Entry(EntryAt, EntryDeed),
    Checkout(CheckoutAt, CheckoutDeed),
    Store(StoreAt, StoreDeed),
    Inside(CheckoutAt, InsideDeed),
    Ref(RefAt, RefDeed),
    RemoteBranch(RemoteBranchAt, RemoteDeed),
    Record(RecordAt, RecordDeed),
    Config(ConfigAt, ConfigDeed),
}

/// What brings the text that is written over a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Over {
    /// A switch, a checkout aligned to its pin, or paths restored.
    Aligned,
    /// A verb that composes, where the branch has nothing of its own.
    FastForward,
    /// A rebase, a merge or a pick, which git lets write over ignored files.
    Replay,
    /// The way back to before an operation, which keeps all it takes off.
    WayBack,
}

/// Why a checkout or a store goes: it decides what in it has to be asked about.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Leaving {
    /// The person had the whole workweave deleted.
    #[default]
    WithItsWorkweave,
    /// The person named this member to be deleted.
    MemberDeleted,
    /// The member is off the list another branch brought; nobody typed a
    /// removal.
    MemberDropped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathDeed {
    WritesOver(Over),
    /// A tool or an integration writes the whole of it.
    ToolWrites,
    /// This path alone goes, not the folder around it.
    Goes,
    IntoCommit(Takes),
    OutOfCommits,
    Repaired,
}

/// How much of a file a commit takes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takes {
    /// All of it, which only a file rwv reads as its input may do.
    AsItStands,
    /// Only what the verb itself was asked to change.
    OwnChange,
    /// What a tool wrote; the facts are those from before it ran.
    ToolOutput { ran_in_this_run: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegionDeed {
    WritesOver,
    /// The commit a pin names was copied by a rebase, and the pin follows it.
    FollowsCopy(CommitId),
    Goes,
    IntoCommit,
    Repaired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryDeed {
    /// Something of rwv's belongs under its name.
    WritesOver,
    /// Its text goes on in the project, and a link takes its place.
    TakenIn,
    Goes,
    GoesWithItsRoot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckoutDeed {
    /// Its commit and files move as [`Writes`](super::facts::Writes) says.
    Moves(Over),
    /// Its files are brought to where its branch already stands.
    CatchesUp,
    /// Git rebases or merges in it, which it refuses over a tracked edit
    /// anywhere.
    HandedToGit,
    /// It's put on its project's branch, away from the one it's on.
    LeavesItsBranch,
    /// It moves on from a commit it stands on with no branch.
    LeavesItsCommit,
    /// A commit is made on it, or the one it stands on is recorded.
    CommitTaken,
    Goes(Leaving),
    /// It's made where it's missing.
    Repaired,
    MovesWhole,
    WriteBitsSet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreDeed {
    /// `home` is the checkout whose folder it lies in, and goes with it.
    Goes {
        home: CheckoutAt,
        leaving: Leaving,
    },
    MovesWhole,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsideDeed {
    /// A submodule goes to the commit its parent now records.
    Follows(Over),
    /// The person switched following off.
    StaysBehind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefDeed {
    Moves,
    /// To a commit that has all it had.
    MovesForward,
    /// To copies of its commits. What it held is held by the restore point that
    /// goes with it, and what the rebase left out is told once it's through.
    Rebased,
    /// Something else takes its name, or its remote dropped it.
    GivesWay,
    Renamed,
    /// A landing puts commits on top of `tip`, which the target's `pin` isn't
    /// at.
    BuiltOn {
        tip: CommitId,
        pin: RegionAt,
    },
    Goes,
    /// The restore point of a branch's rebase, which keeps nothing for good.
    GoesWithItsBranch,
    /// What held a tip for the operation that this is the note of.
    GoesWithItsNote(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteDeed {
    MovesForward,
    Overwritten { tip: CommitId, declared: bool },
    Goes { tip: CommitId },
}

/// How the text of a record reads that is about to be written anew.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordText {
    Reads,
    Unreadable,
    FromANewerRwv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordDeed {
    WrittenAnew(RecordText),
    Goes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigDeed {
    Set {
        a_value_stands: bool,
    },
    /// The verb was asked to change this very value.
    AskedFor,
    Repaired,
}

impl Change {
    pub fn thing(&self) -> Thing {
        match self {
            Self::Path(at, _) => Thing::Path(at.clone()),
            Self::Region(at, _) => Thing::Region(at.clone()),
            Self::Entry(at, _) => Thing::Entry(at.clone()),
            Self::Checkout(at, _) => Thing::Checkout(at.clone()),
            Self::Store(at, _) => Thing::Store(at.clone()),
            Self::Inside(at, _) => Thing::Inside(at.clone()),
            Self::Ref(at, _) => Thing::Ref(at.clone()),
            Self::RemoteBranch(at, _) => Thing::RemoteBranch(at.clone()),
            Self::Record(at, _) => Thing::Record(at.clone()),
            Self::Config(at, _) => Thing::Config(at.clone()),
        }
    }

    /// Whether a commit this thing holds may lose that hold.
    pub(super) fn lets_go(&self) -> bool {
        matches!(
            self,
            Self::Checkout(_, CheckoutDeed::Goes(_))
                | Self::Checkout(_, CheckoutDeed::LeavesItsCommit)
                | Self::Store(_, StoreDeed::Goes { .. })
                | Self::Ref(
                    _,
                    RefDeed::Moves
                        | RefDeed::Rebased
                        | RefDeed::GivesWay
                        | RefDeed::Goes
                        | RefDeed::GoesWithItsBranch
                )
                | Self::RemoteBranch(_, RemoteDeed::Overwritten { .. } | RemoteDeed::Goes { .. })
                | Self::Record(RecordAt::Checkout(_), RecordDeed::Goes)
        )
    }
}

/// What the person said in this command may go, each word with what it
/// covers. None covers a whole store, or a clone where something else belongs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Words {
    pub edits_in: BTreeSet<CheckoutAt>,
    pub commits_on_no_branch_in: BTreeSet<CheckoutAt>,
    pub paths: BTreeSet<PathAt>,
    pub regions: BTreeSet<RegionAt>,
    pub repositories_inside: BTreeSet<CheckoutAt>,
    pub entries: BTreeSet<EntryAt>,
    pub refs: BTreeSet<RefAt>,
    pub remote_tips: BTreeSet<RemoteTipAt>,
    pub records: BTreeSet<RecordAt>,
    /// Checkouts that are gone for good, with the operation stopped in them.
    pub forgotten: BTreeSet<CheckoutAt>,
    /// Links of theirs where a checkout belongs.
    pub links: BTreeSet<CheckoutAt>,
    /// Restore points that are the only home of a version rwv kept.
    pub only_homes: BTreeSet<RefAt>,
}

impl PathAt {
    pub fn new(checkout: &CheckoutAt, path: impl Into<TreePath>) -> Self {
        Self {
            checkout: checkout.clone(),
            path: path.into(),
        }
    }

    /// Where a name that was read lossily is looked for, which may be nowhere.
    pub(crate) fn as_told(&self) -> PathBuf {
        self.checkout.0.join(self.path.to_lossy())
    }

    /// Only of one whose name the disk here can have: what may be another is
    /// refused before it's asked for.
    pub(crate) fn name(&self) -> PathBuf {
        self.path.on_disk().expect("such a name is refused")
    }

    /// As [`name`](Self::name).
    pub(crate) fn on_disk(&self) -> PathBuf {
        self.checkout.0.join(self.name())
    }
}

impl CheckoutAt {
    /// The place of a repository inside this checkout.
    pub fn inside(&self, path: impl Into<TreePath>) -> CheckoutAt {
        CheckoutAt(PathAt::new(self, path).as_told())
    }
}

impl fmt::Display for CheckoutAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.display().fmt(f)
    }
}

impl fmt::Display for StoreAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.display().fmt(f)
    }
}

impl fmt::Display for RootAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.display().fmt(f)
    }
}

impl fmt::Display for PathAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} in {}", self.path, self.checkout)
    }
}

impl fmt::Display for RegionAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.region {
            Region::Managed(name) => write!(f, "rwv's part {name} of {}", self.file),
            Region::Pin(member) => write!(f, "the pin of {member} in {}", self.file),
        }
    }
}

impl fmt::Display for EntryAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}", self.name, self.root)
    }
}

impl fmt::Display for BranchAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "branch {} in {}", self.branch, self.store)
    }
}

impl fmt::Display for RemoteBranchAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let remote = address::hidden(self.remote.name());
        write!(f, "{remote}/{} of {}", self.branch, self.store)
    }
}

impl fmt::Display for RemoteTipAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}", self.branch, self.tip.short())
    }
}

impl fmt::Display for RefAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Branch(at) => at.fmt(f),
            Self::Head { checkout, .. } => write!(f, "the HEAD of {checkout}"),
            Self::Tag { store, tag } => write!(f, "tag {tag} in {store}"),
            Self::RemoteCopy(at) => at.fmt(f),
            Self::RestorePoint { store, name, .. } => {
                write!(f, "restore point {name} in {store}")
            }
            Self::Other { store, spelled } => write!(f, "{spelled} in {store}"),
        }
    }
}

impl fmt::Display for Thing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Path(at) => at.fmt(f),
            Self::Region(at) => at.fmt(f),
            Self::Entry(at) => at.fmt(f),
            Self::Checkout(at) => write!(f, "the checkout {at}"),
            Self::Store(at) => write!(f, "the clone {at}"),
            Self::Inside(at) => write!(f, "the repository {at}"),
            Self::Ref(at) => at.fmt(f),
            Self::RemoteBranch(at) => at.fmt(f),
            Self::Record(RecordAt::Checkout(at)) => write!(f, "the record of {at}"),
            Self::Record(RecordAt::Branch { project, name }) => {
                write!(f, "the record of branch {name} in {project}")
            }
            Self::Record(RecordAt::Note(path)) => path.display().fmt(f),
            Self::Config(at) => {
                write!(f, "{} in {}", address::hidden(&at.key), at.store)
            }
            Self::Line(at) => write!(f, "{} among what {} has ignored", at.line, at.store),
        }
    }
}
