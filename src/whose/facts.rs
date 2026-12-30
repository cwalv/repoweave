//! What was read before anything is judged, one type for each question.
//!
//! Three things stay apart for every question: nobody asked it, it couldn't
//! be read, and it was read and there is nothing. The first two are
//! [`Unread`], and only the third is an answer.

use super::change::{
    BranchAt, CheckoutAt, PathAt, RefAt, RegionAt, RemoteTipAt, RootAt, StoreAt, Thing,
};
use crate::manifest::RepoPath;
use crate::naming::ProjectName;
use crate::tree_path::TreePath;
use crate::vcs::{CommitId, HeldAlone, RawRefName, RemoteHandle, StoppedKind};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Read;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Question {
    WhereItLeads,
    WhichTextsStand,
    WhatTheMoveWrites,
    WhatStandsInTheWay,
    WhatRwvLastWrote,
    WhatRwvWouldWrite,
    StateOfTheCheckout,
    WhoMovedTheBranch,
    WhatTheRecordHolds,
    WhichRepositoriesAreInside,
    WhatOnlyThisHolds,
    WhatStandsOnIt,
    WhetherARemoteHasIt,
    WhetherItLanded,
    WhatStandsAtTheRoot,
    WhetherTheTipWasEverOurs,
    WhatIsThePersonsInTheStore,
    WhereARefStands,
}

/// An answer to one [`Question`], and what the question is asked of.
pub trait Fact {
    const ASKS: Question;
    type Of: Ord + Clone + fmt::Display;
}

/// A question that has no answer, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    pub question: Question,
    pub of: String,
    pub why: WhyUnread,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WhyUnread {
    NotAsked,
    CouldNotRead(String),
    /// It was asked without counting on this thing going too, which may have
    /// been what held the rest.
    AskedWithout(Thing),
}

/// Every answer read to one question.
#[derive(Debug, Clone)]
pub struct Answers<F: Fact>(BTreeMap<F::Of, Result<F, String>>);

impl<F: Fact> Default for Answers<F> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<F: Fact> Answers<F> {
    pub fn read(&mut self, of: F::Of, answer: F) {
        self.0.insert(of, Ok(answer));
    }

    pub fn could_not_read(&mut self, of: F::Of, reason: impl Into<String>) {
        self.0.insert(of, Err(reason.into()));
    }

    #[cfg(test)]
    pub(super) fn asked(&self) -> impl Iterator<Item = &F::Of> {
        self.0.keys()
    }

    /// Every answer, without those that couldn't be read.
    pub(crate) fn all(&self) -> impl Iterator<Item = &F> {
        self.0.values().flatten()
    }

    pub fn of(&self, of: &F::Of) -> Result<&F, Unread> {
        match self.0.get(of) {
            Some(Ok(answer)) => Ok(answer),
            Some(Err(reason)) => Err(unread::<F>(of, WhyUnread::CouldNotRead(reason.clone()))),
            None => Err(unread::<F>(of, WhyUnread::NotAsked)),
        }
    }
}

pub(crate) fn unread<F: Fact>(of: &F::Of, why: WhyUnread) -> Unread {
    Unread {
        question: F::ASKS,
        of: of.to_string(),
        why,
    }
}

#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub leads: Answers<Leads>,
    pub texts: Answers<Texts>,
    pub writes: Answers<Writes>,
    pub standing: Answers<Standing>,
    pub last_wrote: Answers<LastWrote>,
    pub would_write: Answers<WouldWrite>,
    pub state: Answers<CheckoutState>,
    pub branch_moved: Answers<BranchMoved>,
    pub gone_record: Answers<GoneRecord>,
    pub inside: Answers<RepositoriesInside>,
    pub only_here: Answers<OnlyHere>,
    pub on_store: Answers<OnStore>,
    pub on_ref: Answers<OnRef>,
    pub at_remote: Answers<AtRemote>,
    pub landed: Answers<Landed>,
    pub root_entries: Answers<RootEntries>,
    pub ever_ours: Answers<EverOurs>,
    pub own_in_store: Answers<OwnInStore>,
}

/// A text by its content and kind: equal values are equal texts. Whether the
/// file may be written isn't part of it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Text {
    pub kind: TextKind,
    pub digest: Digest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TextKind {
    File,
    Program,
    Link,
    /// A file in which both sides of a conflict stand between marks.
    Conflicted,
    /// The commit a submodule stands at, which is all its parent records of it.
    Submodule,
}

/// Content by the digest rwv records for the files it generates.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest(String);

impl Digest {
    pub fn of(content: &[u8]) -> Self {
        Self(crate::owned_state::owned_digest(content))
    }

    /// All `content` holds, read piece by piece: as [`of`](Self::of) has it,
    /// and of the very bytes, for a text that differs from another by its line
    /// ends alone.
    pub fn of_all(content: &mut dyn Read) -> std::io::Result<(Self, Self)> {
        let (owned, exact) = crate::owned_state::digests_of(content)?;
        Ok((Self(owned), Self(exact)))
    }

    pub fn recorded(digest: impl Into<String>) -> Self {
        Self(digest.into())
    }

    pub(super) fn to_record(&self) -> String {
        self.0.clone()
    }
}

/// A file as one text, or with rwv's parts told from the person's. A part
/// rwv would add and that isn't there yet stands there with no text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parts<T> {
    Whole(T),
    Split {
        rwvs: BTreeMap<super::change::Region, T>,
        rest: T,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Folder(pub PathBuf);

impl fmt::Display for Folder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.display().fmt(f)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Leads {
    WhereItStands,
    ThroughLink { to: PathBuf, whose: PlaceOf },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaceOf {
    /// No weave has it as its own but by this link.
    NobodyElse,
    ThePrimary,
    Workweave(PathBuf),
    OtherWeave(PathBuf),
}

impl Fact for Leads {
    const ASKS: Question = Question::WhereItLeads;
    type Of = Folder;
}

/// The paths of a checkout that aren't simply as its commit has them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Texts {
    /// The commit its files stand at, where its branch was moved to another:
    /// what differs from that is told.
    pub(super) files_at: Option<CommitId>,
    looked_at: LookedAt,
    differing: BTreeMap<TreePath, PathTexts>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LookedAt {
    Everything,
    Only(BTreeSet<TreePath>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathTexts {
    Compared {
        /// Git is told not to look at it, so only its bytes tell.
        hidden: bool,
        versions: Parts<Versions>,
    },
    /// Absent because git was told so.
    Sparse,
    Ignored {
        /// An enabled integration declares the name as its tool's output.
        tool_output: bool,
    },
    /// Another repository: what is in it is told by [`RepositoriesInside`]
    /// alone.
    Repository {
        /// Git tracks a file at this path, and takes the repository for a
        /// change of it.
        in_a_files_place: bool,
    },
    /// Something stands there, and why it can't be told what.
    CouldNotRead(String),
}

/// What stands at a path, or in one part of a file: `None` where that has
/// nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Versions {
    pub committed: Option<Text>,
    pub staged: Staged,
    pub file: Option<Text>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Staged {
    Nothing,
    Text(Text),
    /// Both sides of a conflict.
    Unsettled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AtPath<'a> {
    /// As the commit has it, or absent from both.
    AsCommitted,
    Differs(&'a PathTexts),
    /// In another repository, which stands at this path here.
    InRepository(TreePath),
    NotLookedAt,
}

impl Texts {
    pub(super) fn of_the_whole_checkout(differing: BTreeMap<TreePath, PathTexts>) -> Self {
        Self {
            files_at: None,
            looked_at: LookedAt::Everything,
            differing,
        }
    }

    pub fn of_only(paths: BTreeSet<TreePath>, differing: BTreeMap<TreePath, PathTexts>) -> Self {
        Self {
            files_at: None,
            looked_at: LookedAt::Only(paths),
            differing,
        }
    }

    pub(crate) fn but_what_tools_make(mut self) -> BTreeMap<TreePath, PathTexts> {
        let is_made = |texts: &PathTexts| matches!(texts, PathTexts::Ignored { tool_output: true });
        self.differing.retain(|_, texts| !is_made(texts));
        self.differing
    }

    /// Everything that differs, where the whole checkout was looked at.
    pub(super) fn all(&self) -> Option<&BTreeMap<TreePath, PathTexts>> {
        match self.looked_at {
            LookedAt::Everything => Some(&self.differing),
            LookedAt::Only(_) => None,
        }
    }

    /// An ignored folder and another repository answer for everything below
    /// them.
    pub(super) fn at(&self, path: &TreePath) -> AtPath<'_> {
        for place in path.above().chain([path.clone()]) {
            match self.differing.get(&place) {
                Some(PathTexts::Repository { .. }) => return AtPath::InRepository(place),
                Some(ignored @ PathTexts::Ignored { .. }) => return AtPath::Differs(ignored),
                Some(texts) if place == *path => return AtPath::Differs(texts),
                _ => {}
            }
        }
        match &self.looked_at {
            LookedAt::Everything => AtPath::AsCommitted,
            LookedAt::Only(paths) if paths.contains(path) => AtPath::AsCommitted,
            LookedAt::Only(_) => AtPath::NotLookedAt,
        }
    }
}

impl Fact for Texts {
    const ASKS: Question = Question::WhichTextsStand;
    type Of = CheckoutAt;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writes {
    pub from: CommitId,
    pub to: CommitId,
    pub paths: BTreeMap<TreePath, Parts<Brings>>,
    pub submodules: BTreeSet<TreePath>,
}

/// What a move does to one path, or to one part of a file; `to` is `None`
/// where it takes the path away. The digests are of any kind, the same for both
/// sides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brings {
    pub from: Option<Text>,
    pub to: Option<Text>,
}

impl Brings {
    pub(super) fn changes(&self) -> bool {
        self.from != self.to
    }
}

impl Fact for Writes {
    const ASKS: Question = Question::WhatTheMoveWrites;
    type Of = CheckoutAt;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    Nothing,
    /// The very bytes the move brings.
    SameBytes,
    File,
    /// A file with this in it, where its being ignored doesn't answer for it.
    Text(Digest),
    Folder {
        files: Vec<TreePath>,
        repositories: Vec<CheckoutAt>,
    },
    Repository(CheckoutAt),
}

impl Fact for Standing {
    const ASKS: Question = Question::WhatStandsInTheWay;
    type Of = PathAt;
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Written {
    File(PathAt),
    Region(RegionAt),
}

impl fmt::Display for Written {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(at) => at.fmt(f),
            Self::Region(at) => at.fmt(f),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LastWrote {
    /// No digest is recorded, so nothing says the text is rwv's.
    NoRecord,
    Content(Digest),
    /// rwv wrote it because a person said so: a pin set to a commit.
    ByWord,
}

impl Fact for LastWrote {
    const ASKS: Question = Question::WhatRwvLastWrote;
    type Of = Written;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WouldWrite {
    /// No enabled integration declares it, and it's no file of rwv's.
    Nothing,
    /// `now` is `None` where only the tool can say.
    Generated {
        integration: Integration,
        now: Option<Digest>,
    },
    RwvsOwn {
        now: Option<Digest>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Integration {
    WasOn,
    GoesOnInThisRun,
    GoesOffInThisRun,
    /// Off before this run, and what it left is still there.
    WasOff,
}

impl Fact for WouldWrite {
    const ASKS: Question = Question::WhatRwvWouldWrite;
    type Of = Written;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckoutState {
    pub stands: Stands,
    /// The reason given with the lock, which may be empty.
    pub locked: Option<String>,
    pub stopped: Option<StoppedIn>,
    /// `None` where it's on no branch.
    pub on: Option<RawRefName>,
    pub used_by_another_process: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stands {
    /// Linked to a store that lies elsewhere.
    Linked {
        store: StoreAt,
    },
    /// Linked to a clone that isn't the weave's.
    LinkedElsewhere {
        store: StoreAt,
    },
    /// The folder the store itself lies in, where a clone belongs.
    HomeOf {
        store: StoreAt,
    },
    /// A clone where a linked checkout belongs.
    CloneInstead {
        store: StoreAt,
        work: WorkInside,
    },
    /// A link, to something that isn't this member's checkout.
    Link {
        to: PathBuf,
    },
    Missing {
        its_root_too: bool,
    },
    StoreGone {
        store: StoreAt,
    },
    NoRepository,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoppedIn {
    pub operation: StoppedKind,
    pub started_by: StartedBy,
    pub branches_held: Vec<RawRefName>,
    /// It is the making or the removing of the checkout itself, which another
    /// removal ends.
    pub is_of_the_checkout: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartedBy {
    /// The stop is marked with an operation whose own record names it, or went
    /// with the whole workweave; or it's a write of its own that was cut short.
    Rwv,
    ThePerson,
}

impl Fact for CheckoutState {
    const ASKS: Question = Question::StateOfTheCheckout;
    type Of = CheckoutAt;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchMoved {
    No,
    Yes {
        by: MovedBy,
        files_at: CommitId,
        contains_files_at: bool,
    },
    /// No log says where the files stand.
    NoLog,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovedBy {
    HereWithMessage,
    HereWithoutMessage,
    Elsewhere,
}

impl BranchMoved {
    /// The commit the files stand at, where they go along with the branch: it
    /// was moved from elsewhere, or forward and without a word in the log.
    pub fn files_go_along(&self) -> Option<&CommitId> {
        match self {
            Self::Yes {
                by: MovedBy::Elsewhere,
                files_at,
                ..
            }
            | Self::Yes {
                by: MovedBy::HereWithoutMessage,
                files_at,
                contains_files_at: true,
            } => Some(files_at),
            Self::Yes { .. } | Self::No | Self::NoLog => None,
        }
    }
}

impl Fact for BranchMoved {
    const ASKS: Question = Question::WhoMovedTheBranch;
    type Of = CheckoutAt;
}

/// What a store's record of a checkout holds whose folder is gone, the commits
/// once everything in `beside` is gone too.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GoneRecord {
    pub beside: BTreeSet<Thing>,
    pub staged: Vec<String>,
    pub commits: Vec<CommitId>,
    pub own_refs: Vec<(String, CommitId)>,
    pub stopped: Option<StoppedKind>,
    pub submodule_stores: Vec<StoreAt>,
}

impl GoneRecord {
    pub(super) fn holds_nothing(&self) -> bool {
        let beside = self.beside.clone();
        *self
            == Self {
                beside,
                ..Self::default()
            }
    }
}

impl Fact for GoneRecord {
    const ASKS: Question = Question::WhatTheRecordHolds;
    type Of = CheckoutAt;
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepositoriesInside(pub BTreeMap<CheckoutAt, Inside>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inside {
    pub store: StoreAt,
    /// The store goes with the folder it was found in.
    pub store_is_inside: bool,
    pub submodule: bool,
    pub work: WorkInside,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkInside {
    /// Its log shows only clone, checkout and reset.
    OnlyFetched {
        /// Or nothing says that it came from a server, or it is the submodule
        /// of a linked checkout, whose clone has a copy to ask.
        from_a_folder_here: bool,
    },
    Possible,
}

impl WorkInside {
    /// Nobody worked in it, and its remote stands elsewhere: no question.
    pub fn is_none(self) -> bool {
        let nobody_worked = Self::OnlyFetched {
            from_a_folder_here: false,
        };
        self == nobody_worked
    }
}

impl Fact for RepositoriesInside {
    const ASKS: Question = Question::WhichRepositoriesAreInside;
    type Of = Folder;
}

/// The commits that nothing of a person's holds but this, once everything in
/// `beside` is gone too. The commit a parent records for a submodule is held by
/// the parent. A checkout's own commit, on no branch, is
/// [`HeldKind::CheckedOut`](crate::vcs::HeldKind::CheckedOut).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OnlyHere {
    pub beside: BTreeSet<Thing>,
    pub tips: Vec<(HeldAlone, CommitId)>,
    /// Commits of a store that goes which nothing in it names but the log of
    /// where its checkouts stood.
    pub logged: Vec<CommitId>,
    /// What refs of a store that goes name that is no commit: a tag with a text
    /// of its own, a file.
    pub objects: Vec<(HeldAlone, CommitId)>,
    /// Tags of a store that goes, each with what it names, that neither a store
    /// it was made from nor a remote that was asked has.
    pub own_tags: BTreeSet<(String, CommitId)>,
    /// How many tags of a store that goes a remote may have that was not asked.
    /// None of them is in `tips`, `objects` or `own_tags`.
    pub unasked_tags: usize,
}

impl Fact for OnlyHere {
    const ASKS: Question = Question::WhatOnlyThisHolds;
    type Of = Thing;
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OnStore {
    pub checkouts: Vec<CheckoutAt>,
    /// Clones that take their objects from it.
    pub borrowers: Vec<PathBuf>,
    pub projects: Vec<ListedBy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListedBy {
    Project(ProjectName),
    /// The project it goes for, as another member: one place, two paths.
    AsAnother(RepoPath),
    /// Its list can't be read, so it may.
    MayBe(ProjectName),
}

impl Fact for OnStore {
    const ASKS: Question = Question::WhatStandsOnIt;
    type Of = StoreAt;
}

/// What stands on a ref, the pins once everything in `beside` is gone too.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OnRef {
    pub beside: BTreeSet<Thing>,
    pub landing_into_it: Vec<RawRefName>,
    /// Those that have it checked out, or stopped in an operation that moves
    /// it in the end.
    pub checkouts: Vec<CheckoutAt>,
    /// Those stopped in a bisect that goes back to it.
    pub bisecting: Vec<CheckoutAt>,
    /// Those of its members that only a project's branch names.
    pub of_its_members: Vec<BranchAt>,
    /// The live locks that pin a commit only this holds.
    pub pinned_by: Vec<(String, CommitId)>,
}

impl Fact for OnRef {
    const ASKS: Question = Question::WhatStandsOnIt;
    type Of = RefAt;
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommitAt {
    pub store: StoreAt,
    pub commit: CommitId,
}

impl fmt::Display for CommitAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} in {}", self.commit.short(), self.store)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtRemote {
    Has(RemoteHandle),
    None,
    /// None that answered has it, and these didn't answer.
    NoAnswer(Vec<Silent>),
}

/// A remote that gave no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Silent {
    pub remote: RemoteHandle,
    pub why: String,
}

impl Fact for AtRemote {
    const ASKS: Question = Question::WhetherARemoteHasIt;
    type Of = CommitAt;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Landed {
    Into(RawRefName),
    Not {
        target: RawRefName,
        commits: Vec<CommitId>,
    },
}

impl Fact for Landed {
    const ASKS: Question = Question::WhetherItLanded;
    type Of = RefAt;
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RootEntries(pub BTreeMap<String, RootEntry>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootEntry {
    Rwvs,
    CopyAsMade,
    CopyChanged,
    Disposable,
    ToolOutput,
    LinkAsMade {
        to: PathBuf,
    },
    /// A link the person made, or made lead elsewhere.
    PersonsLink {
        to: PathBuf,
    },
    Undeclared,
}

impl Fact for RootEntries {
    const ASKS: Question = Question::WhatStandsAtTheRoot;
    type Of = RootAt;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EverOurs {
    Yes,
    No { theirs: Vec<WrittenBy> },
    CannotTell,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenBy {
    pub commit: CommitId,
    pub summary: String,
    pub author: String,
}

impl Fact for EverOurs {
    const ASKS: Question = Question::WhetherTheTipWasEverOurs;
    type Of = RemoteTipAt;
}

/// What a person set up in a store beside commits; what git and rwv write by
/// themselves isn't in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnInStore {
    pub hooks: Vec<String>,
    /// By name alone: a value can be a password.
    pub config: Vec<String>,
    pub excludes: Vec<String>,
    /// Who commits there, as `user.name=<name>`: easily typed again.
    pub identity: Vec<String>,
}

impl Fact for OwnInStore {
    const ASKS: Question = Question::WhatIsThePersonsInTheStore;
    type Of = StoreAt;
}
