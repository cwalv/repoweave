//! Handles: a [`Store`] and the [`Checkout`]s of it, opened once and held.
//!
//! A handle remembers paths, never anything read through them.

use super::{CheckoutView, CommitId, History, Spelled, ToolReadiness, VcsError};
use crate::path_spelling::CanonicalPath;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// What a backend is and whether the tool it drives can run rwv's operations,
/// read once per process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub name: &'static str,
    /// The oldest release of the tool this backend runs on, spelled as the
    /// tool numbers its releases.
    pub minimum_release: String,
    pub readiness: ToolReadiness,
}

/// The file identity of a store's directory: two spellings of one directory
/// (case on a case-insensitive filesystem, a symlinked parent, a verbatim
/// prefix) are one id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum StoreId {
    File {
        volume: u64,
        index: u128,
    },
    /// A filesystem that names no file identity: the resolved spelling is the
    /// whole answer there.
    Spelling(CanonicalPath),
}

impl StoreId {
    pub(crate) fn of(dir: &Path) -> Result<Self, VcsError> {
        match crate::liveness::directory_identity(dir) {
            Ok(Some((volume, index))) => Ok(Self::File { volume, index }),
            Ok(None) => Ok(Self::Spelling(CanonicalPath::of(dir))),
            Err(source) => Err(VcsError::Io {
                ctx: format!("failed to read the identity of {}", dir.display()),
                source,
            }),
        }
    }
}

/// An object and ref store. Every checkout of one store opened in a process
/// shares the one `Store`.
pub trait StoreOps: Send + Sync + std::fmt::Debug {
    fn id(&self) -> &StoreId;

    /// The directory where the store keeps what all its checkouts share.
    fn shared_dir(&self) -> &Path;

    /// The directory of the checkout the store lives in, `None` for a store
    /// with no checkout of its own.
    fn home(&self) -> Result<Option<&Path>, VcsError>;

    fn history(&self) -> &dyn History;

    /// The names display text shows for each of `at`, where the store has
    /// one: a commit with none is absent. Of several names on one commit, a
    /// name shaped like a release wins. Read when asked, never kept.
    fn display_names(&self, at: &[CommitId]) -> Result<BTreeMap<CommitId, String>, VcsError>;
}

/// One working copy of a store.
pub trait CheckoutOps: Send + Sync + std::fmt::Debug {
    fn dir(&self) -> &Path;
    fn store(&self) -> &Store;
    /// Whether this is the checkout the store lives in.
    fn is_store_home(&self) -> bool;

    /// The directory where the VCS keeps this checkout's own state.
    ///
    /// Refuses [`VcsError::Replaced`] when the checkout's pointer to it no
    /// longer names the directory it named at open: core reopens.
    fn private_dir(&self) -> Result<&Path, VcsError>;

    /// The commit `spelled` names as read from this checkout, `None` where it
    /// names none.
    ///
    /// Refuses [`VcsError::AmbiguousRevision`] where the spelling names
    /// different commits by different meanings, naming each.
    fn resolve(&self, spelled: &Spelled) -> Result<Option<CommitId>, VcsError>;

    /// What the checkout holds now.
    fn view(&self) -> Result<CheckoutView, VcsError>;
}

pub type Store = Arc<dyn StoreOps>;
pub type Checkout = Arc<dyn CheckoutOps>;

impl dyn CheckoutOps + '_ {
    /// [`CheckoutOps::resolve`], keeping the spelling to show where it differs
    /// from the id.
    pub fn resolve_spelled(
        &self,
        spelled: &Spelled,
    ) -> Result<Option<super::ResolvedRevisionId>, VcsError> {
        Ok(self
            .resolve(spelled)?
            .map(|id| super::ResolvedRevisionId::from_canonical(id, Some(spelled.to_string()))))
    }
}
