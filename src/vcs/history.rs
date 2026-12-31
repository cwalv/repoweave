//! Facts about commit ids, read from a store.
//!
//! Every question names its commits by id, and an id names its content in any
//! store, so an answer is true wherever it was read. A backend may keep an
//! answer for the life of its [`Store`](super::Store).

use super::{CommitId, CommittedFile, DerivedContentPolicy, PatchEquivalents, TreeId, VcsError};
use std::borrow::Cow;
use std::collections::BTreeSet;

pub trait History: Send + Sync {
    /// How `a` stands to `b` by ancestry.
    fn relation(&self, a: &CommitId, b: &CommitId) -> Result<Relation, VcsError>;

    /// The best common ancestors of `a` and `b`; empty when they share no
    /// history.
    fn merge_bases(&self, a: &CommitId, b: &CommitId) -> Result<Vec<CommitId>, VcsError>;

    /// The commits of `range`, newest first, never a commit before one it is
    /// a parent of.
    fn commits(&self, range: &Range) -> Result<Vec<CommitInfo>, VcsError>;

    /// The bytes of `path` in each tree `at` names, in the order asked;
    /// `None` where that tree holds no file there.
    fn file_in_each(
        &self,
        at: &[ContentAt<'_>],
        path: &str,
    ) -> Result<Vec<Option<Vec<u8>>>, VcsError>;

    /// The bytes of each of `paths` in the tree `at` names, in the order asked;
    /// `None` where that tree holds no file there.
    fn files_at(&self, at: ContentAt<'_>, paths: &[&str])
        -> Result<Vec<Option<Vec<u8>>>, VcsError>;

    /// Those of `of` that name a commit this store holds.
    fn held(&self, of: &[CommitId]) -> Result<BTreeSet<CommitId>, VcsError>;

    /// Every file of `at`'s tree.
    fn files(&self, at: &CommitId) -> Result<Vec<CommittedFile>, VcsError>;

    /// The paths whose content differs between the trees of `from` and `to`:
    /// a comparison of two trees, not a walk, so a path changed and changed
    /// back between them is absent.
    fn changed_paths(&self, from: &CommitId, to: &CommitId) -> Result<Vec<String>, VcsError>;

    /// Those of `paths` that `at` declares derived.
    fn derived_among(&self, paths: &[String], at: &CommitId) -> Result<BTreeSet<String>, VcsError>;

    /// The change from `from`'s tree to `to`'s as the VCS shows it to an
    /// operator, as text: a comparison of two trees, as `changed_paths` is.
    ///
    /// For git: `git diff <from> <to>`, with the operator's own diff settings.
    fn diff(&self, from: &CommitId, to: &CommitId) -> Result<String, VcsError>;

    /// The merge of `theirs` into `ours`, read from their objects alone:
    /// the merged tree, written as an object and into no checkout, and the
    /// paths that conflict. A path `ours` declares derived resolves as
    /// `derived` says, the same as a merge of `theirs` in a checkout of
    /// `ours` resolves it.
    fn merge(
        &self,
        ours: &CommitId,
        theirs: &CommitId,
        derived: &DerivedContentPolicy,
    ) -> Result<super::Merged, VcsError>;

    /// Which of `of` carry a change equivalent to a commit of `among`, each
    /// paired with it; which carry none; and the commit of `among` whose
    /// change equals the change of `of` taken together, from the first
    /// parent of the oldest to the newest. `of` is newest first, as
    /// [`History::commits`] lists it.
    fn patch_equivalents(
        &self,
        of: &[CommitId],
        among: &Range,
    ) -> Result<PatchEquivalents, VcsError>;
}

/// The tree a file is read in: a commit's, or one no commit need name, such
/// as the tree [`History::merge`] wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentAt<'a> {
    Commit(&'a CommitId),
    Tree(&'a TreeId),
}

impl<'a> From<&'a CommitId> for ContentAt<'a> {
    fn from(commit: &'a CommitId) -> Self {
        Self::Commit(commit)
    }
}

impl<'a> From<&'a TreeId> for ContentAt<'a> {
    fn from(tree: &'a TreeId) -> Self {
        Self::Tree(tree)
    }
}

impl std::fmt::Display for ContentAt<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Commit(commit) => f.write_str(commit.short()),
            Self::Tree(tree) => write!(f, "tree {}", tree.as_str()),
        }
    }
}

/// How one commit stands to another by ancestry, with the number of commits
/// each side holds that the other does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    Same,
    /// The other is an ancestor of this one, which holds this many commits more.
    Ahead(u32),
    /// This one is an ancestor of the other, which holds this many commits more.
    Behind(u32),
    Diverged {
        ahead: u32,
        behind: u32,
    },
    /// The two share no commit.
    Unrelated,
}

impl Relation {
    /// How the other stands to this one.
    pub fn from_the_other(self) -> Self {
        match self {
            Self::Ahead(by) => Self::Behind(by),
            Self::Behind(by) => Self::Ahead(by),
            Self::Diverged { ahead, behind } => Self::Diverged {
                ahead: behind,
                behind: ahead,
            },
            Self::Same | Self::Unrelated => self,
        }
    }

    /// Whether every commit of the other is in this one's history.
    pub fn contains_other(self) -> bool {
        matches!(self, Relation::Same | Relation::Ahead(_))
    }

    /// Whether this one is in the other's history.
    pub fn is_contained(self) -> bool {
        matches!(self, Relation::Same | Relation::Behind(_))
    }

    /// Whether neither is in the other's history.
    pub fn is_diverged(self) -> bool {
        matches!(self, Relation::Diverged { .. } | Relation::Unrelated)
    }
}

/// The commits `to` reaches and none of `excluding` reaches; along first
/// parents only where `first_parent`; and, where `touching` names paths, only
/// those whose content of one of them differs from one of their parents', or
/// that add it.
///
/// A question about which refs exist ("commits no branch reaches") is a range
/// whose `excluding` the caller fills from the refs it read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Range {
    pub to: Vec<CommitId>,
    pub excluding: Vec<CommitId>,
    pub first_parent: bool,
    pub touching: Vec<String>,
    /// At most this many, the newest.
    pub newest: Option<usize>,
}

impl Range {
    /// `commit` alone.
    pub fn only(commit: &CommitId) -> Self {
        Range {
            to: vec![commit.clone()],
            newest: Some(1),
            ..Range::default()
        }
    }

    /// The commits `tip` reaches that `base` does not.
    pub fn beyond(tip: &CommitId, base: &CommitId) -> Self {
        Range {
            to: vec![tip.clone()],
            excluding: vec![base.clone()],
            ..Range::default()
        }
    }

    /// Every commit `tip` reaches.
    pub fn reached_by(tip: &CommitId) -> Self {
        Range {
            to: vec![tip.clone()],
            ..Range::default()
        }
    }
}

/// One commit of a [`Range`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitInfo {
    pub id: CommitId,
    /// In order; the first is the branch a merge was made on.
    pub parents: Vec<CommitId>,
    /// The first line of its message.
    pub summary: String,
    /// Who wrote it, and when; the same in every copy a rebase or an amend makes.
    pub authored: String,
    /// Its message, less every annotation it records.
    pub message: String,
    pub annotations: Vec<Annotation>,
    /// The commit the backend records this one was copied from.
    pub copied_from: Option<CommitId>,
}

impl CommitInfo {
    /// The values recorded under `key`, in the order written.
    pub fn annotation_values<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.annotations
            .iter()
            .filter(move |a| a.key.eq_ignore_ascii_case(key))
            .map(|a| a.value.as_str())
    }
}

/// A key and value a commit records beside its message. The value holds no
/// line break.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Annotation {
    pub key: Cow<'static, str>,
    pub value: String,
}

/// A revision as someone spelled it, and who: the only way a name becomes a
/// commit is [`CheckoutOps::resolve`](super::CheckoutOps::resolve) of one of these.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Spelled {
    text: String,
    by: SpelledBy,
}

/// Where a [`Spelled`] revision was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpelledBy {
    /// Typed by the operator on the command line.
    Operator,
    /// Written in a manifest.
    Manifest,
    /// Written in a lock.
    Lock,
}

impl Spelled {
    pub fn by_operator(text: impl Into<String>) -> Self {
        Self::new(text, SpelledBy::Operator)
    }

    pub fn in_manifest(text: impl Into<String>) -> Self {
        Self::new(text, SpelledBy::Manifest)
    }

    pub fn in_lock(text: impl Into<String>) -> Self {
        Self::new(text, SpelledBy::Lock)
    }

    fn new(text: impl Into<String>, by: SpelledBy) -> Self {
        Self {
            text: text.into(),
            by,
        }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn by(&self) -> SpelledBy {
        self.by
    }
}

impl std::fmt::Display for Spelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::fmt::Display for SpelledBy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SpelledBy::Operator => "typed",
            SpelledBy::Manifest => "the manifest's",
            SpelledBy::Lock => "the lock's",
        })
    }
}

impl dyn History + '_ {
    /// Whether `ancestor` is `descendant` or in its history.
    pub fn is_ancestor(
        &self,
        ancestor: &CommitId,
        descendant: &CommitId,
    ) -> Result<bool, VcsError> {
        Ok(self.relation(ancestor, descendant)?.is_contained())
    }

    /// `commit`'s own facts; `None` where the range from it lists nothing.
    pub fn commit(&self, commit: &CommitId) -> Result<Option<CommitInfo>, VcsError> {
        Ok(self
            .commits(&Range {
                to: vec![commit.clone()],
                first_parent: true,
                ..Range::default()
            })?
            .into_iter()
            .next())
    }

    /// Whether `commit` is `tip` or one of its first parents.
    pub fn on_first_parents(&self, tip: &CommitId, commit: &CommitId) -> Result<bool, VcsError> {
        let chain = Range {
            to: vec![tip.clone()],
            first_parent: true,
            ..Range::default()
        };
        Ok(self.commits(&chain)?.iter().any(|c| c.id == *commit))
    }

    /// The commits `tip` holds that `base` lacks, and the reverse.
    pub fn ahead_behind(
        &self,
        base: &CommitId,
        tip: &CommitId,
    ) -> Result<(usize, usize), VcsError> {
        Ok((
            self.commits(&Range::beyond(tip, base))?.len(),
            self.commits(&Range::beyond(base, tip))?.len(),
        ))
    }

    /// The commits of `commits` that `target` holds a recorded copy of: a
    /// commit `target` reaches and none of them does, recording it copies one.
    pub fn copied_into(
        &self,
        commits: &[CommitId],
        target: &CommitId,
    ) -> Result<std::collections::BTreeSet<CommitId>, VcsError> {
        let range = Range {
            to: vec![target.clone()],
            excluding: commits.to_vec(),
            ..Range::default()
        };
        Ok(self
            .commits(&range)?
            .into_iter()
            .filter_map(|c| c.copied_from)
            .filter(|from| commits.contains(from))
            .collect())
    }

    /// The bytes of `path` in the tree `at` names; `None` where that tree
    /// holds no file there.
    pub fn file(&self, at: ContentAt<'_>, path: &str) -> Result<Option<Vec<u8>>, VcsError> {
        Ok(self.file_in_each(&[at], path)?.pop().flatten())
    }

    /// Those of `of` that a commit of `tips` is or has in its history.
    pub fn contained(
        &self,
        of: &[CommitId],
        tips: &[CommitId],
    ) -> Result<BTreeSet<CommitId>, VcsError> {
        if of.is_empty() || tips.is_empty() {
            return Ok(BTreeSet::new());
        }
        let outside: BTreeSet<CommitId> = self
            .commits(&Range {
                to: of.to_vec(),
                excluding: tips.to_vec(),
                ..Range::default()
            })?
            .into_iter()
            .map(|c| c.id)
            .collect();
        Ok(of
            .iter()
            .filter(|commit| !outside.contains(commit))
            .cloned()
            .collect())
    }

    /// The bytes of `path` in the tree `at` names, as text.
    pub fn text<'a>(
        &self,
        at: impl Into<ContentAt<'a>>,
        path: &str,
    ) -> Result<Option<String>, VcsError> {
        let at = at.into();
        Ok(self.texts_in_each(&[at], path)?.pop().flatten())
    }

    /// [`History::file_in_each`] as text.
    pub fn texts_in_each(
        &self,
        at: &[ContentAt<'_>],
        path: &str,
    ) -> Result<Vec<Option<String>>, VcsError> {
        at.iter()
            .zip(self.file_in_each(at, path)?)
            .map(|(at, bytes)| as_text(at, path, bytes))
            .collect()
    }

    /// [`History::files_at`] as text, or why one isn't.
    pub fn texts_at<const N: usize>(
        &self,
        at: &CommitId,
        paths: [&str; N],
    ) -> Result<[Result<Option<String>, VcsError>; N], VcsError> {
        let at = ContentAt::Commit(at);
        let mut read = self.files_at(at, &paths)?.into_iter();
        Ok(paths.map(|path| as_text(&at, path, read.next().flatten())))
    }
}

fn as_text(
    at: &ContentAt<'_>,
    path: &str,
    bytes: Option<Vec<u8>>,
) -> Result<Option<String>, VcsError> {
    let text = bytes.map(String::from_utf8).transpose();
    text.map_err(|_| {
        VcsError::io(
            format!("{path} at {at} is not UTF-8"),
            std::io::Error::from(std::io::ErrorKind::InvalidData),
        )
    })
}
