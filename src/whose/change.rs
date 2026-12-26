//! What a verb is about to do, thing by thing, and what the person who typed
//! it said may go.

use crate::manifest::RepoPath;
use crate::vcs::{BackupName, CommitId, RawRefName, RemoteHandle};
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
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RootAt(pub PathBuf);

/// A path in a checkout, with forward slashes and none at its end.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PathAt {
    pub checkout: CheckoutAt,
    pub path: String,
}

/// A part of a file that rwv writes while a person edits the rest.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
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
    Tag { store: StoreAt, tag: RawRefName },
    RemoteCopy(RemoteBranchAt),
    RestorePoint { store: StoreAt, name: BackupName },
    Other { store: StoreAt, spelled: String },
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
    /// A switch, a fast-forward, a checkout aligned to its pin, a restore.
    Forward,
    /// A rebase, a merge or a pick, which git lets write over ignored files.
    Replay,
    /// The way back to before an operation, which keeps all it takes off.
    WayBack,
}

/// Why a checkout or a store goes: it decides what in it has to be asked about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leaving {
    /// The person had the whole workweave deleted.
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
    /// A tool writes it, going on from the file as it stands.
    ToolWrites,
    Goes,
    IntoCommit(Takes),
    OutOfCommits,
    Repaired,
}

/// How much of a file a commit takes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takes {
    AsItStands,
    /// Only what the verb itself was asked to change.
    OwnChange,
    /// What a tool wrote; the facts are those from before it ran.
    ToolOutput {
        ran_in_this_run: bool,
    },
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
    WritesOver,
    Goes,
    GoesWithItsRoot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckoutDeed {
    /// Its commit and files move as [`Writes`](super::facts::Writes) says.
    Moves(Over),
    /// Its files are brought to where its branch already stands.
    CatchesUp,
    LeavesItsBranch,
    Goes(Leaving),
    /// It's made where it's missing, or made right where it stands.
    Repaired,
    MovesWhole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreDeed {
    Goes(Leaving),
    MovesWhole,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsideDeed {
    /// A submodule goes to the commit its parent now records.
    Follows(Over),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefDeed {
    Moves { to: CommitId },
    Goes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteDeed {
    MovesForward,
    Overwritten { tip: CommitId, declared: bool },
    Goes { tip: CommitId },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordDeed {
    WrittenAnew,
    Goes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigDeed {
    Set,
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
                | Self::Store(_, StoreDeed::Goes(_))
                | Self::Ref(_, _)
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
}

impl PathAt {
    pub fn new(checkout: &CheckoutAt, path: impl Into<String>) -> Self {
        Self {
            checkout: checkout.clone(),
            path: path.into(),
        }
    }
}

impl CheckoutAt {
    /// The place of a repository inside this checkout.
    pub fn inside(&self, path: &str) -> CheckoutAt {
        CheckoutAt(self.0.join(path))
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
        write!(f, "{}/{} of {}", self.remote, self.branch, self.store)
    }
}

impl fmt::Display for RemoteTipAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}", self.branch, self.tip.short())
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
            Self::Ref(RefAt::Branch(at)) => at.fmt(f),
            Self::Ref(RefAt::Tag { store, tag }) => write!(f, "tag {tag} in {store}"),
            Self::Ref(RefAt::RemoteCopy(at)) => at.fmt(f),
            Self::Ref(RefAt::RestorePoint { store, name }) => {
                write!(f, "restore point {name} in {store}")
            }
            Self::Ref(RefAt::Other { store, spelled }) => write!(f, "{spelled} in {store}"),
            Self::RemoteBranch(at) => at.fmt(f),
            Self::Record(RecordAt::Checkout(at)) => write!(f, "the record of {at}"),
            Self::Record(RecordAt::Branch { project, name }) => {
                write!(f, "the record of branch {name} in {project}")
            }
            Self::Record(RecordAt::Note(path)) => path.display().fmt(f),
            Self::Config(at) => write!(f, "{} in {}", at.key, at.store),
        }
    }
}
