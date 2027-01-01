//! The files of a checkout and what its VCS notes of them, read and made for a
//! writer that puts both in place by itself.

use super::{CommitId, FileChange, Forget, Looks, Midst, Start, TreeId, VcsError};
use crate::path_spelling::CanonicalPath;
use crate::plan::afterwards::Hook;
use crate::tree_path::TreePath;
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::writer::effects::Numbered;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// A file as a commit has it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tracked {
    pub mode: String,
    pub id: String,
}

impl Tracked {
    pub fn is_submodule(&self) -> bool {
        self.mode == "160000"
    }
}

/// Paths of a checkout, `None` where there is to be no file.
pub type Paths = BTreeMap<TreePath, Option<Tracked>>;

/// A text as the file of a checkout has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum OnDisk {
    /// As the VCS writes it there, with its line ends and filters. Any file it
    /// would record so is this one.
    Recorded(Tracked),
    /// The very bytes that are stored. A link has no others.
    Bytes(Tracked),
}

impl OnDisk {
    pub fn text(&self) -> &Tracked {
        match self {
            Self::Recorded(text) | Self::Bytes(text) => text,
        }
    }
}

/// Files of a checkout, `None` where there is to be none.
pub type FilesOnDisk = BTreeMap<TreePath, Option<OnDisk>>;

/// What is recorded of a path in conflict: base, ours and theirs, each `None`
/// where that side has no file.
pub type Stages = [Option<Tracked>; 3];

/// What the index has of a path, and what its file is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stands {
    pub index: Option<Tracked>,
    pub file: Option<OnDisk>,
}

impl Stands {
    pub fn alike(is: Option<Tracked>) -> Self {
        let index = is.clone();
        let file = is.map(OnDisk::Recorded);
        Self { index, file }
    }
}

/// How a path stands in a checkout, in its file and in the index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Place {
    /// In both as the commit has it.
    Committed(Option<Tracked>),
    /// As it's named, whatever the commit has.
    Named(Stands),
    /// In conflict in the index, with whatever its file holds, if it has one.
    InConflict {
        file: Option<Tracked>,
        stages: Stages,
    },
    /// A submodule's commit in the index, or that there is none. What stands in
    /// its folder is the submodule's own.
    Submodule(Option<Tracked>),
    /// In the index as the commit has it and marked there as left out, with no
    /// file.
    LeftOut(Tracked),
}

pub type Places = BTreeMap<TreePath, Place>;

impl Place {
    /// The text of its file, however that is written.
    pub fn file(&self) -> Option<&Tracked> {
        match self {
            Self::Committed(is) => is.as_ref(),
            Self::Named(is) => is.file.as_ref().map(OnDisk::text),
            Self::InConflict { file, .. } => file.as_ref().filter(|file| !file.is_submodule()),
            Self::Submodule(_) | Self::LeftOut(_) => None,
        }
    }

    pub fn on_disk(&self) -> Option<OnDisk> {
        match self {
            Self::Named(is) => is.file.clone(),
            _ => self.file().cloned().map(OnDisk::Recorded),
        }
    }

    /// Its one entry in the index, which one in conflict hasn't.
    pub fn index(&self) -> Option<&Tracked> {
        match self {
            Self::Committed(is) | Self::Submodule(is) => is.as_ref(),
            Self::LeftOut(is) => Some(is),
            Self::Named(is) => is.index.as_ref(),
            Self::InConflict { .. } => None,
        }
    }

    pub fn stages(&self) -> Option<&Stages> {
        match self {
            Self::Committed(_) | Self::Named(_) | Self::Submodule(_) | Self::LeftOut(_) => None,
            Self::InConflict { stages, .. } => Some(stages),
        }
    }

    /// Every text it has, in the file and in the index.
    pub fn texts(&self) -> impl Iterator<Item = &Tracked> {
        let of_stages = self.stages().into_iter().flatten().flatten();
        let of_both = self.index().into_iter().chain(self.file());
        of_both.chain(of_stages)
    }

    /// Have the commit it's of bring `is` there instead of what was `planned`.
    pub(crate) fn has_become(&mut self, planned: &Self, is: Self) -> Result<(), String> {
        let committed = |of: &Self| of.file().or(of.index()).cloned();
        let has_its_texts = match self {
            Self::InConflict { file, .. } => *file == committed(planned),
            _ => self.file() == planned.file() && self.index() == planned.index(),
        };
        match self {
            Self::Named(_) | Self::InConflict { .. } if !has_its_texts => {
                let why = "it was changed as the commit was made, and a text of its own is to \
                           stand there that knows nothing of that";
                return Err(why.to_owned());
            }
            Self::Named(Stands {
                file: Some(OnDisk::Bytes(_)),
                ..
            }) => {
                *self = match is {
                    Self::Committed(Some(text)) => Self::Named(Stands {
                        index: Some(text.clone()),
                        file: Some(OnDisk::Bytes(text)),
                    }),
                    is => is,
                }
            }
            Self::LeftOut(_) => {
                *self = is;
                self.leave_out();
            }
            Self::Named(_) | Self::Committed(_) | Self::Submodule(_) => *self = is,
            Self::InConflict { file, .. } => *file = committed(&is),
        }
        Ok(())
    }

    /// Whether what stands in its folder is a submodule's own.
    pub fn is_a_submodules(&self) -> bool {
        match self {
            Self::Submodule(_) => true,
            Self::InConflict { file, .. } => file.as_ref().is_some_and(Tracked::is_submodule),
            Self::Committed(_) | Self::Named(_) | Self::LeftOut(_) => false,
        }
    }

    /// Whether nothing on the disk tells the two apart.
    pub fn is_as(&self, other: &Self) -> bool {
        let all = |of: &Self| {
            let is_left_out = matches!(of, Self::LeftOut(_));
            let (index, stages) = (of.index().cloned(), of.stages().cloned());
            (of.on_disk(), index, stages, is_left_out)
        };
        all(self) == all(other)
    }

    /// Have what the commit alone says of it stand in the index alone, and what has
    /// no file anyway. A text that is named comes to stand even where the rest is
    /// left out.
    pub(crate) fn leave_out(&mut self) {
        if let Self::Committed(Some(is))
        | Self::Named(Stands {
            index: Some(is),
            file: None,
        }) = self
        {
            *self = Self::LeftOut(is.clone());
        }
    }
}

/// The files of a commit, or of the tree of one that isn't made yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Files {
    Of(CommitId),
    Planned(TreeId),
}

impl Files {
    pub(crate) fn as_str(&self) -> &str {
        match self {
            Self::Of(commit) => commit.as_str(),
            Self::Planned(tree) => tree.as_str(),
        }
    }
}

/// What the texts of a store are wanted for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wanted {
    /// To lead these paths of a checkout from the one to the other, and back.
    Led([Files; 2], BTreeSet<TreePath>),
    /// To make a checkout of the commit.
    Made(CommitId),
}

impl Wanted {
    pub(crate) fn sides(&self) -> Vec<Files> {
        match self {
            Self::Led(sides, _) => sides.to_vec(),
            Self::Made(commit) => vec![Files::Of(commit.clone())],
        }
    }
}

/// The texts that a store hasn't, each by its name, at the paths they are of.
pub type Lacks = BTreeMap<TreePath, BTreeSet<String>>;

pub trait ReadsCheckouts: Sync {
    /// Each path that `from` and `to` have otherwise, as the first and as the
    /// second has it.
    fn brings(
        &self,
        store: &StoreAt,
        from: &Files,
        to: &Files,
    ) -> Result<BTreeMap<TreePath, [Option<Tracked>; 2]>, VcsError>;

    /// The paths that `commit` has otherwise than its first parent, or all it has.
    fn changed_by(
        &self,
        store: &StoreAt,
        commit: &CommitId,
    ) -> Result<BTreeSet<TreePath>, VcsError>;

    /// Every file that `of` has.
    fn all(&self, store: &StoreAt, of: &Files) -> Result<Paths, VcsError>;

    /// `paths` as `of` has them, each `None` where it has no file.
    fn has(
        &self,
        store: &StoreAt,
        of: &Files,
        paths: &BTreeSet<&TreePath>,
    ) -> Result<Paths, VcsError>;

    /// Those of `paths` that no file is written for in the checkout at `at`, by the
    /// rules a person gave the VCS.
    fn left_out(
        &self,
        at: &CheckoutAt,
        paths: &BTreeSet<TreePath>,
    ) -> Result<BTreeSet<TreePath>, VcsError>;

    /// What has the checkout at `at` leave `path` out, a rule or a mark on that path
    /// alone, and the line that takes it back.
    fn why_left_out(&self, at: &CheckoutAt, path: &TreePath, by_rule: bool) -> String;

    /// The files that stand in the checkout at `at` as its commit has them, though its
    /// rules leave them out.
    fn stand_outside(&self, at: &CheckoutAt) -> Result<BTreeMap<TreePath, Tracked>, VcsError>;

    /// Whether `store` was cloned without some of the texts.
    fn is_partial(&self, store: &StoreAt) -> Result<bool, VcsError>;

    /// What `store` lacks of the texts that are `wanted`, those of the files that say
    /// how the VCS writes them included.
    fn lacks_for(&self, store: &StoreAt, wanted: &Wanted) -> Result<Lacks, VcsError>;

    /// The line that gets `store` the folders that one of `sides` has and it hasn't,
    /// `None` where it lacks none.
    fn gets_folders(&self, store: &StoreAt, sides: &[Files]) -> Result<Option<String>, VcsError>;

    /// Those of `texts`, or of commits, that `store` hasn't.
    fn lacks(&self, store: &StoreAt, texts: &BTreeSet<&str>) -> Result<Vec<String>, VcsError>;

    /// Those of `paths` that the index of the checkout at `at` has, or the commit it's
    /// on.
    fn tracked(
        &self,
        at: &CheckoutAt,
        paths: &BTreeSet<TreePath>,
    ) -> Result<BTreeSet<TreePath>, VcsError>;

    /// Those of `paths` that the VCS is told to pass over there, and that aren't in
    /// the index all the same.
    fn passed_over(
        &self,
        at: &CheckoutAt,
        paths: &BTreeSet<TreePath>,
    ) -> Result<BTreeSet<TreePath>, VcsError>;

    /// Whether the file at `path` of the checkout at `at`, which the VCS records as
    /// `text`, has the very bytes it would write there with `to` checked out. A link
    /// has no others.
    fn is_as_written(
        &self,
        at: &CheckoutAt,
        path: &TreePath,
        text: &Tracked,
        to: &CommitId,
    ) -> Result<bool, VcsError>;

    /// Whether `paths` stand so in the checkout at `at`. Whether a file is the
    /// one that is [`Recorded`](OnDisk::Recorded) is the VCS's to say: line ends
    /// and filters are no edit there, and are one in a file that stands by its
    /// [`Bytes`](OnDisk::Bytes).
    fn stand(&self, at: &CheckoutAt, paths: &Places) -> Result<Stand, VcsError>;

    /// What keeps the checkout at `at` from going to another branch or onto none:
    /// an operation stopped in it, a search too, or a file in conflict anywhere.
    fn keeps_from_switching(&self, at: &CheckoutAt) -> Result<Option<String>, VcsError>;

    /// Both [`keeps_from_switching`](Self::keeps_from_switching) and
    /// [`stand`](Self::stand), by one reading of the index.
    fn stand_to_switch(
        &self,
        at: &CheckoutAt,
        paths: &Places,
    ) -> Result<(Option<String>, Result<Stand, VcsError>), VcsError>;

    fn midst(&self, at: &CheckoutAt, looks: &Looks) -> Result<Midst, VcsError>;

    /// Whether the branch that `it` began on has, at `tip`, all it was to take in.
    fn has_taken_in(&self, it: &Start, tip: &CommitId) -> Result<bool, VcsError>;

    /// How the tracked files of the checkout at `at` can be written in. It
    /// reads every one's metadata.
    fn bits(&self, at: &CheckoutAt) -> Result<Bits, VcsError>;

    /// What of a person's a file at `path` would be written into or over that
    /// is no file: a link or a repository above it, a folder in its place.
    fn in_the_way(&self, at: &CheckoutAt, path: &TreePath) -> Option<String>;

    /// What keeps a submodule from having its folder at `path`. One that is
    /// there does for it, with whatever is in it.
    fn in_a_submodules_way(&self, at: &CheckoutAt, path: &TreePath) -> Option<String>;

    /// How the submodule at `path` stands to being recorded at `to`.
    fn submodule_at(
        &self,
        at: &CheckoutAt,
        path: &TreePath,
        to: Option<&Tracked>,
    ) -> Result<SubmoduleAt, VcsError>;
}

/// How a submodule's folder stands to the commit that is to be recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmoduleAt {
    /// Nothing is checked out there that would move, or it's there already.
    Nothing,
    /// The folder isn't a checkout of it, or won't be tracked.
    Apart(String),
    Behind(SubmoduleBehind),
}

/// A submodule's checkout that stands at another commit than is to be recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmoduleBehind {
    pub store: StoreAt,
    pub commit: CommitId,
    /// Why it stays where it is, with what a person can run.
    pub stays: Option<String>,
    /// Where its store hasn't the commit.
    pub lacks: Option<LacksCommit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LacksCommit {
    /// Its clone's copy on this disk, or its own store where there is none.
    pub from: StoreAt,
    pub is_there: bool,
    /// Whether somebody's work keeps the submodule, whatever it lacks.
    pub is_kept: bool,
}

/// Whether the files of a checkout can be written in, as its role has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WriteBit {
    Writable,
    ReadOnly,
}

impl WriteBit {
    pub fn other(self) -> Self {
        match self {
            Self::Writable => Self::ReadOnly,
            Self::ReadOnly => Self::Writable,
        }
    }
}

impl std::fmt::Display for WriteBit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Writable => "writable",
            Self::ReadOnly => "read-only",
        })
    }
}

/// The tracked regular files of a checkout that stand.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bits {
    pub closed: Option<String>,
    pub files: BTreeMap<TreePath, Bit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bit {
    owner_writes: bool,
    anybody_writes: bool,
    /// Another name leads to the same file.
    pub shared: bool,
    /// Its text isn't the recorded one, or the VCS is told not to look.
    pub edited: bool,
    written: (u64, Option<std::time::SystemTime>),
}

impl Bit {
    /// `None` where no regular file stands at `at`.
    pub(crate) fn of(at: &Path) -> std::io::Result<Option<Self>> {
        let meta = match at.symlink_metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(meta.file_type().is_file().then(|| Self {
            owner_writes: crate::settle::owner_can_write(&meta),
            anybody_writes: crate::settle::any_write_bit(&meta),
            shared: crate::settle::shares_inode(&meta),
            edited: false,
            written: (meta.len(), meta.modified().ok()),
        }))
    }

    pub(crate) fn holds(&self, side: WriteBit) -> bool {
        match side {
            WriteBit::Writable => self.owner_writes,
            WriteBit::ReadOnly => !self.anybody_writes,
        }
    }

    /// Whether it's left as it is on the way to `side`.
    pub(crate) fn stays(&self, side: WriteBit) -> bool {
        self.edited && side == WriteBit::ReadOnly
    }

    pub(crate) fn is_still(&self, at: &Path) -> bool {
        matches!(Self::of(at), Ok(Some(now)) if now.written == self.written)
    }
}

impl Bits {
    pub(crate) fn to_bring(&self, side: WriteBit) -> impl Iterator<Item = (&TreePath, &Bit)> {
        let to_bring = move |(_, bit): &(&TreePath, &Bit)| !bit.holds(side) && !bit.stays(side);
        self.files.iter().filter(to_bring)
    }
}

/// How a checkout stands beside what a plan has of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stand {
    /// What keeps rwv from writing in the checkout at all.
    pub closed: Option<String>,
    /// The paths that aren't as the plan has them, each with why.
    pub differ: BTreeMap<TreePath, String>,
    /// Those whose file is as committed and which are in conflict still: a
    /// conflict that was left alone is no edit.
    pub conflicts: BTreeMap<TreePath, Stages>,
    /// Those that are marked as left out, with no file, and are otherwise as the
    /// plan has them.
    pub left_out: BTreeSet<TreePath>,
}

/// No other rwv writes in the checkout for as long as this lives.
#[derive(Debug)]
pub struct HeldCheckout {
    pub(crate) private_dir: CanonicalPath,
    pub(crate) _hold: Box<dyn std::fmt::Debug>,
}

/// Several checkouts are written side by side.
pub trait WritesCheckouts: ReadsCheckouts + MakesCommits + super::WritesWholeCheckouts {
    /// Have `store` hold `commit` and all it's made of, as `from` on this disk does:
    /// the objects alone, by no ref and with no note of it. No remote is asked.
    fn bring_over(
        &self,
        by: &Numbered,
        store: &StoreAt,
        from: &StoreAt,
        commit: &CommitId,
    ) -> Result<(), VcsError>;

    /// Have `store` get `texts` from the remote that promised them, all in one go or
    /// none of them.
    fn fetch_texts(
        &self,
        by: &Numbered,
        store: &StoreAt,
        texts: &BTreeSet<String>,
    ) -> Result<(), VcsError>;

    /// Each of `all` that stands, held, or `Busy` at once where another process writes
    /// in one.
    fn hold(
        &self,
        by: &Numbered,
        all: &BTreeSet<CheckoutAt>,
    ) -> Result<Vec<HeldCheckout>, VcsError>;

    /// Where the index of the checkout at `at` stands.
    fn index_of(&self, at: &CheckoutAt) -> Result<PathBuf, VcsError>;

    /// Lay `files` in `folder`, which is inside the checkout: one that is
    /// recorded as the VCS would write it at its own place with `to` there. It
    /// answers what the VCS has to say to the person of files it wrote, such as
    /// that a filter failed which needn't work.
    fn lay(
        &self,
        by: &Numbered,
        at: &CheckoutAt,
        to: &CommitId,
        files: &FilesOnDisk,
        folder: &Path,
    ) -> Result<String, VcsError>;

    /// The id of what the VCS would record of the file `laid` if it stood at `path`
    /// in the checkout at `at` with `to` there.
    fn recorded_of(
        &self,
        at: &CheckoutAt,
        to: &CommitId,
        path: &TreePath,
        laid: &Path,
    ) -> Result<String, VcsError>;

    /// Have `index`, a copy of that of the checkout at `at`, hold what a commit `has`
    /// for each path that it holds just as the second of `sides` and not as the first,
    /// where the commit doesn't, or what somebody had staged there before. Which those
    /// were.
    fn give_back(
        &self,
        by: &Numbered,
        at: &CheckoutAt,
        index: &Path,
        sides: &[Places; 2],
        has: &Paths,
    ) -> Result<Vec<TreePath>, VcsError>;

    /// Bring `paths` into `index`, a copy of that of the checkout at `at`. All
    /// else in it stays, and so does what the person had marked.
    fn note_in(
        &self,
        by: &Numbered,
        at: &CheckoutAt,
        paths: &Places,
        index: &Path,
    ) -> Result<(), VcsError>;

    /// Have `index` know the files as they stand at `at` now, so that none
    /// that is as recorded counts as changed.
    fn refresh(&self, by: &Numbered, at: &CheckoutAt, index: &Path) -> Result<(), VcsError>;

    /// Have the VCS keep how the conflicts in the files were answered, where a person
    /// has it do so. It may write an answer that it knows into a file.
    fn note_answers(&self, by: &Numbered, at: &CheckoutAt) -> Result<(), VcsError>;

    /// Have the VCS do it. What came of it only the checkout tells: an error is also
    /// what a stop ends with.
    fn start(&self, by: &Numbered, it: &Start) -> Result<(), VcsError>;

    /// Take that part of what is stopped in the checkout away. Its files and its index
    /// stay, and may be locked.
    fn forget(&self, by: &Numbered, at: &CheckoutAt, part: Forget) -> Result<(), VcsError>;
}

/// A commit whose tree and parents are in the store.
#[derive(Debug, Clone)]
pub struct ToMake {
    pub tree: TreeId,
    pub parents: Vec<CommitId>,
    pub message: String,
    /// Git is not to sign it, whatever is set.
    pub unsigned: bool,
}

/// Commits that no checkout's files or index are touched for.
pub trait MakesCommits {
    /// The text at `path` in `tree`.
    fn text_in(&self, store: &StoreAt, tree: &TreeId, path: &TreePath)
        -> Result<Vec<u8>, VcsError>;

    /// `tree` with `changes` made to it.
    fn tree_with(
        &self,
        by: &Numbered,
        store: &StoreAt,
        tree: &TreeId,
        changes: &[FileChange],
    ) -> Result<TreeId, VcsError>;

    /// Whether the person has a hook that may refuse `commit`, made in `dir`.
    fn has_hooks_for(&self, dir: &Path, commit: &ToMake) -> Result<bool, VcsError>;

    /// Lay the files of `commit` in `folder`, inside the checkout at `at`, as a
    /// checkout of their own, with nothing of it noted in the store.
    fn lay_whole(
        &self,
        by: &Numbered,
        at: &CheckoutAt,
        commit: &ToMake,
        folder: &Path,
    ) -> Result<(), VcsError>;

    /// Ask the hooks about `commit` as it is laid in `folder`, and answer it as
    /// they leave it, or what the one says that refuses.
    fn ask_hooks(
        &self,
        by: &Numbered,
        at: &CheckoutAt,
        commit: ToMake,
        folder: &Path,
    ) -> Result<Result<ToMake, String>, VcsError>;

    /// The folder of the VCS's own that is this checkout's alone.
    fn folder_of(&self, at: &CheckoutAt) -> Result<PathBuf, VcsError>;

    /// Whether the person has set this one, which has no say in anything.
    fn has_hook(&self, hook: &Hook) -> Result<bool, VcsError>;

    /// Run it as the VCS does once it's done; what it says goes to standard error.
    fn run_hook(&self, by: &Numbered, hook: &Hook) -> Result<(), String>;

    /// Make `commit` from `dir`, asking nobody.
    fn make(&self, by: &Numbered, dir: &Path, commit: &ToMake) -> Result<CommitId, VcsError>;
}
